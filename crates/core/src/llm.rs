use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};

use crate::keys;
use crate::model::Fix;
use crate::settings::Model;
use crate::spend::{Charge, Kind, Meter, cost};

const MAX_ATTEMPTS: u32 = 4;
const IDLE_LIMIT: Duration = Duration::from_secs(180);
const MEDIA_LIMIT: Duration = Duration::from_secs(600);
const VIDEO_LIMIT: Duration = Duration::from_secs(1200);
const VIDEO_POLL: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 10 });
const MAX_TEXT_BYTES: usize = 8 << 20;
const MAX_MEDIA_BYTES: usize = 96 << 20;

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("Не выбрана модель")]
    NoModel,
    #[error("Ключ не подошёл")]
    Key,
    #[error("Кончились деньги на счёте сервиса")]
    Money,
    #[error("Сервис просит подождать: слишком много запросов")]
    Rate,
    /// Соединения не было: запрос точно ничего не стоил, его можно повторить.
    #[error("Нет связи с сервисом")]
    Offline,
    #[error("Заказ отменён")]
    Unwanted,
    #[error("Связь с сервисом оборвалась")]
    Network,
    #[error("Сервис не ответил вовремя")]
    Timeout,
    #[error("Сервис ответил ошибкой {0}")]
    Server(u16),
    #[error("Сервис отказал: {0}")]
    Refused(String),
    #[error("Сервис ответил непонятно")]
    Unreadable,
    #[error("В записи не разобрать слов. Скажите ещё раз")]
    Unheard,
    #[error("Ответ модели не поместился по длине")]
    Truncated,
    #[error("{0}")]
    Keychain(String),
    #[error(transparent)]
    Acp(#[from] crate::acp::AcpError),
}

impl LlmError {
    pub fn needs_settings(&self) -> bool {
        match self {
            Self::Acp(error) => error.needs_settings(),
            _ => matches!(self, Self::NoModel | Self::Key | Self::Money | Self::Keychain(_)),
        }
    }

    pub fn fix(&self) -> Fix {
        match self {
            Self::Key | Self::Money | Self::Keychain(_) => Fix::Connections,
            // Вход и программа агента чинятся там же, где сервисы.
            Self::Acp(error) if error.needs_settings() => Fix::Connections,
            _ if self.needs_settings() => Fix::Settings,
            _ => Fix::Retry,
        }
    }

    /// Заказ не приняли: денег он точно не стоил, и «Повторить» может отправить тот же самый.
    pub fn is_unsent(&self) -> bool {
        matches!(self, Self::Rate | Self::Offline)
    }

    fn is_passing(&self) -> bool {
        matches!(self, Self::Rate | Self::Offline | Self::Network | Self::Timeout | Self::Server(500..))
    }
}

impl From<reqwest::Error> for LlmError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() { Self::Timeout } else { Self::Network }
    }
}

/// Согласие на один заказ: тратится у самой отправки и возвращается, если сервис заказ не принял.
pub trait Consent: Send + Sync {
    fn take(&self) -> bool;
    /// `false` — за это время человек передумал.
    fn give_back(&self) -> bool;
}

#[derive(Clone)]
pub struct Llm {
    http: Client,
    base: String,
    key: String,
    model: String,
    /// Название модели и счётчик расходов; без счётчика только тесты.
    name: String,
    meter: Option<Meter>,
    consent: Option<Arc<dyn Consent>>,
}

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub text: String,
    pub reasoning: String,
    pub reasoning_details: Vec<Value>,
    pub calls: Vec<Call>,
}

impl Reply {
    pub(crate) async fn read(
        response: Response,
        mut charge: Charge,
        mut on_text: impl FnMut(&str),
    ) -> Result<Self, LlmError> {
        let mut streamed = Streamed::default();
        read_stream(response, MAX_TEXT_BYTES, &mut charge, |delta| {
            streamed.take(delta, &mut on_text);
        })
        .await?;
        Ok(streamed.reply())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub makes_text: bool,
    pub makes_images: bool,
    pub makes_audio: bool,
    pub makes_video: bool,
    pub makes_transcripts: bool,
    pub takes_images: bool,
    pub price: Option<String>,
}

pub(crate) fn http() -> Client {
    Client::builder()
        .connect_timeout(Duration::from_secs(20))
        // Перенаправление увело бы ключ на чужой адрес.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

impl Llm {
    pub fn of(model: Option<&Model>, meter: &Meter) -> Result<Self, LlmError> {
        let model = model.ok_or(LlmError::NoModel)?;
        let key = keys::read(&model.service)
            .map_err(|error| LlmError::Keychain(error.to_string()))?
            .ok_or(LlmError::Key)?;
        Ok(Self {
            http: http(),
            base: model.service.clone(),
            key,
            model: model.id.clone(),
            name: model.name.clone(),
            meter: Some(meter.clone()),
            consent: None,
        })
    }

    pub fn with_consent(&self, consent: impl Consent + 'static) -> Self {
        Self { consent: Some(Arc::new(consent)), ..self.clone() }
    }

    fn charge(&self, kind: Kind) -> Charge {
        self.meter.as_ref().map_or_else(Charge::none, |meter| meter.charge(kind, &self.name, &self.base))
    }

    pub fn name(&self) -> String {
        format!("{} {}", self.base, self.model)
    }

    /// Платный запрос повторяется сам, только если отказ точно ничего не стоил.
    async fn post(&self, kind: Kind, path: &str, body: &Value) -> Result<(Response, Charge), LlmError> {
        self.post_up_to(kind, path, body, MAX_ATTEMPTS).await
    }

    async fn post_up_to(
        &self,
        kind: Kind,
        path: &str,
        body: &Value,
        attempts: u32,
    ) -> Result<(Response, Charge), LlmError> {
        let mut attempt = 1;
        loop {
            let request = self.http.post(format!("{}/{path}", self.base)).bearer_auth(&self.key).json(body);
            // До отправки: остановленный на полпути запрос сервис мог уже выполнить.
            let charge = self.charge(kind);
            // Последним перед отправкой: «нет», записанное раньше, заказ останавливает.
            if self.consent.as_ref().is_some_and(|consent| !consent.take()) {
                charge.free();
                return Err(LlmError::Unwanted);
            }
            let (error, wait) = match timeout(MEDIA_LIMIT, request.send()).await {
                Err(_) => return Err(LlmError::Timeout),
                Ok(Ok(response)) if response.status().is_success() => return Ok((response, charge)),
                // Тело не читаем: оно может задержаться, а согласие уже пора вернуть.
                Ok(Ok(response)) if response.status() == StatusCode::TOO_MANY_REQUESTS => {
                    charge.free();
                    (LlmError::Rate, retry_after(&response))
                }
                Ok(Ok(response)) => {
                    if was_free(response.status()) {
                        charge.free();
                    }
                    return Err(refusal(response).await);
                }
                Ok(Err(error)) if error.is_connect() => {
                    charge.free();
                    (LlmError::Offline, 2)
                }
                Ok(Err(error)) => return Err(error.into()),
            };
            if self.consent.as_ref().is_some_and(|consent| !consent.give_back()) {
                return Err(LlmError::Unwanted);
            }
            if attempt >= attempts {
                return Err(error);
            }
            sleep(Duration::from_secs(wait)).await;
            attempt += 1;
        }
    }

    pub async fn chat(
        &self,
        messages: &[Value],
        tools: &[Value],
        on_text: impl FnMut(&str),
    ) -> Result<Reply, LlmError> {
        let (response, charge) = self.start(messages, tools, MAX_ATTEMPTS).await?;
        Reply::read(response, charge, on_text).await
    }

    /// Ошибка отсюда пришла до ответа; из `Reply::read` — уже посреди него.
    pub(crate) async fn start(
        &self,
        messages: &[Value],
        tools: &[Value],
        attempts: u32,
    ) -> Result<(Response, Charge), LlmError> {
        let mut body = json!({ "model": self.model, "messages": messages, "stream": true });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        self.post_up_to(Kind::Agent, "chat/completions", &body, attempts).await
    }

    /// Ищет сам OpenRouter, отдельный ключ не нужен. Отдаёт пересказ модели и отдельно ссылки на страницы.
    pub async fn search(&self, query: &str) -> Result<(String, Vec<String>), LlmError> {
        let ask = format!(
            "Найди в интернете: {query}\n\nИщи одним запросом. Ответь только списком находок, до десяти. \
             На каждую три строки: заголовок, полный адрес страницы, выдержка с фактами и датами. \
             Не добавляй ничего, чего нет на найденных страницах."
        );
        let body = json!({
            "model": self.model,
            "messages": [{ "role": "user", "content": ask }],
            "tools": [{ "type": "openrouter:web_search", "parameters": { "max_results": 8 } }],
        });
        let (response, mut charge) = self.post(Kind::Search, "chat/completions", &body).await?;
        let answer: Value = read_json(response, MAX_TEXT_BYTES).await?;
        charge.price(cost(&answer["usage"]["cost"]));
        // Без этой отметки поиска не было, и ответ модель сочинила.
        let used = &answer["usage"]["server_tool_use_details"];
        let is_found = ["web_search_requests", "tool_calls_executed"]
            .iter()
            .any(|count| used[count].as_u64().is_some_and(|count| count > 0));
        let message = &answer["choices"][0]["message"];
        match message["content"].as_str() {
            Some(text) if is_found => Ok((text.into(), citations(message))),
            _ => Err(LlmError::Refused("поиск не сработал".into())),
        }
    }

    /// Речь в текст, язык модель узнаёт сама. Формат запроса OpenAI: его знают и совместимые сервисы.
    pub async fn transcribe(&self, wav: &[u8]) -> Result<String, LlmError> {
        let file = Part::bytes(wav.to_vec()).file_name("voice.wav").mime_str("audio/wav")?;
        let form = Form::new().text("model", self.model.clone()).part("file", file);
        let url = format!("{}/audio/transcriptions", self.base);
        let mut charge = self.charge(Kind::Speech);
        let sent = self.http.post(url).bearer_auth(&self.key).multipart(form).send();
        let response = match timeout(IDLE_LIMIT, sent).await {
            Err(_) => return Err(LlmError::Timeout),
            Ok(Err(error)) if error.is_connect() => {
                charge.free();
                return Err(LlmError::Offline);
            }
            Ok(sent) => sent?,
        };
        if !response.status().is_success() {
            if was_free(response.status()) {
                charge.free();
            }
            return Err(refusal(response).await);
        }
        let answer: Value = read_json(response, MAX_TEXT_BYTES).await?;
        charge.price(cost(&answer["usage"]["cost"]));
        let said = answer["text"].as_str().ok_or(LlmError::Unreadable)?;
        let said: String =
            said.trim().chars().filter(|c| !c.is_control() || *c == '\n').take(20_000).collect();
        // Ошибкой, а не пустой строкой: запись остаётся для «Повторить».
        if said.is_empty() { Err(LlmError::Unheard) } else { Ok(said) }
    }

    pub async fn image(
        &self,
        prompt: &str,
        references: &[Vec<u8>],
        aspect_ratio: &str,
    ) -> Result<Vec<u8>, LlmError> {
        let mut body = json!({ "model": self.model, "prompt": prompt, "aspect_ratio": aspect_ratio });
        if !references.is_empty() {
            body["input_references"] = references.iter().map(|jpeg| image_part(jpeg)).collect::<Value>();
        }
        let (response, mut charge) = self.post(Kind::Images, "images", &body).await?;
        let answer: Value = read_json(response, MAX_MEDIA_BYTES).await?;
        charge.price(cost(&answer["usage"]["cost"]));
        answer["data"][0]["b64_json"]
            .as_str()
            .and_then(|text| BASE64_STANDARD.decode(text).ok())
            .ok_or(LlmError::Unreadable)
    }

    async fn get(&self, path: &str, max_bytes: usize) -> Result<Vec<u8>, LlmError> {
        let sent = self.http.get(format!("{}/{path}", self.base)).bearer_auth(&self.key).send();
        let response = timeout(IDLE_LIMIT, sent).await.map_err(|_| LlmError::Timeout)??;
        match response.status() {
            status if status.is_success() => read_bytes(response, max_bytes).await,
            // OpenRouter так отвечает, пока готовый файл ещё переносится.
            StatusCode::CONFLICT => Err(LlmError::Rate),
            _ => Err(refusal(response).await),
        }
    }

    /// Заказывает вертикальное видео и возвращает номер заказа.
    pub async fn order_video(
        &self,
        prompt: &str,
        first_frame: Option<&[u8]>,
        seconds: u32,
    ) -> Result<String, LlmError> {
        let mut body =
            json!({ "model": self.model, "prompt": prompt, "aspect_ratio": "9:16", "duration": seconds });
        if let Some(jpeg) = first_frame {
            let mut frame = image_part(jpeg);
            frame["frame_type"] = json!("first_frame");
            body["frame_images"] = json!([frame]);
        }
        let (response, mut charge) = self.post(Kind::Video, "videos", &body).await?;
        let job: Value = read_json(response, MAX_TEXT_BYTES).await?;
        let id = job["id"].as_str().filter(|id| is_order(id)).ok_or(LlmError::Unreadable)?;
        // Цена приходит сразу или с готовым заказом под тем же номером.
        charge.name(self.video_reference(id));
        charge.price(cost(&job["usage"]["cost"]));
        Ok(id.to_owned())
    }

    fn video_reference(&self, id: &str) -> String {
        // Метка чата: одинаковые номера в двух чатах не должны делить запись.
        let tag = self.meter.as_ref().map_or("", Meter::tag);
        format!("video:{tag}:{}:{id}", self.base)
    }

    fn price_video(&self, id: &str, usd: Option<f64>) {
        if let Some(meter) = &self.meter {
            meter.settle(&self.video_reference(id), Kind::Video, &self.name, &self.base, usd);
        }
    }

    /// Заказ уже оплачен, поэтому обрыв связи ожидание не прерывает.
    pub async fn video(&self, id: &str) -> Result<Vec<u8>, LlmError> {
        // Номер мог прийти из чужой папки клиента.
        if !is_order(id) {
            return Err(LlmError::Refused("номер заказа испорчен".into()));
        }
        let path = format!("videos/{id}");
        let started = Instant::now();
        while started.elapsed() < VIDEO_LIMIT {
            sleep(VIDEO_POLL).await;
            let job: Value = match self.get(&path, MAX_TEXT_BYTES).await {
                Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| LlmError::Unreadable)?,
                Err(error) if error.is_passing() => continue,
                Err(error) => return Err(error),
            };
            if job["status"] == "completed" {
                self.price_video(id, cost(&job["usage"]["cost"]));
            }
            match job["status"].as_str() {
                Some("completed") => match self.get(&format!("{path}/content"), MAX_MEDIA_BYTES).await {
                    Err(error) if error.is_passing() => {}
                    done => return done,
                },
                Some("failed" | "cancelled" | "expired") => {
                    // Неудачное видео тоже могли посчитать: без цены в ответе она неизвестна.
                    self.price_video(id, cost(&job["usage"]["cost"]));
                    let error = &job["error"];
                    let reason =
                        error.as_str().or(error["message"].as_str()).unwrap_or("видео не получилось");
                    return Err(LlmError::Refused(reason.chars().take(200).collect()));
                }
                _ => {}
            }
        }
        Err(LlmError::Timeout)
    }

    pub async fn music(&self, prompt: &str) -> Result<Vec<u8>, LlmError> {
        let body = json!({
            "model": self.model,
            "messages": [{ "role": "user", "content": prompt }],
            "modalities": ["text", "audio"],
            "stream": true,
        });
        let (response, mut charge) = self.post(Kind::Music, "chat/completions", &body).await?;
        let mut sound = Vec::new();
        let mut is_broken = false;
        read_stream(response, MAX_MEDIA_BYTES, &mut charge, |delta| {
            // Каждый кусок закодирован отдельно, склеивать base64 нельзя.
            if let Some(data) = delta["audio"]["data"].as_str() {
                match BASE64_STANDARD.decode(data) {
                    Ok(bytes) => sound.extend(bytes),
                    Err(_) => is_broken = true,
                }
            }
        })
        .await
        // Работа уже началась и могла быть оплачена, что бы ни говорила ошибка.
        .map_err(|error| if error.is_unsent() { LlmError::Network } else { error })?;
        if sound.is_empty() || is_broken { Err(LlmError::Unreadable) } else { Ok(sound) }
    }
}

fn citations(message: &Value) -> Vec<String> {
    let items = message["annotations"].as_array().into_iter().flatten();
    items
        .filter_map(|item| {
            let kind = item["type"]
                .as_str()
                .filter(|kind| matches!(*kind, "url_citation" | "web_search_citation"))?;
            item[kind]["url"].as_str().map(str::to_owned)
        })
        .collect()
}

/// Номер встаёт в адрес запроса, который уходит с ключом.
fn is_order(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

pub fn audio_part(wav: &[u8]) -> Value {
    json!({ "type": "input_audio", "input_audio": { "data": BASE64_STANDARD.encode(wav), "format": "wav" } })
}

pub fn image_part(jpeg: &[u8]) -> Value {
    let url = format!("data:image/jpeg;base64,{}", BASE64_STANDARD.encode(jpeg));
    json!({ "type": "image_url", "image_url": { "url": url } })
}

/// Заодно проверка ключа: без него список не отдают.
pub async fn models(base: &str, key: &str) -> Result<Vec<ModelInfo>, LlmError> {
    #[derive(Deserialize)]
    struct Answer {
        data: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        id: String,
        name: Option<String>,
        architecture: Option<Architecture>,
        #[serde(default)]
        pricing: Value,
    }
    #[derive(Deserialize)]
    struct Architecture {
        #[serde(default)]
        input_modalities: Vec<String>,
        #[serde(default)]
        output_modalities: Vec<String>,
    }

    let http = http();
    let get = async |path: &str| -> Result<Response, LlmError> {
        let response = http
            .get(format!("{base}/{path}"))
            .bearer_auth(key)
            .timeout(Duration::from_secs(40))
            .send()
            .await?;
        if response.status().is_success() { Ok(response) } else { Err(refusal(response).await) }
    };
    // Список моделей OpenRouter открыт всем, а ключ он проверяет только здесь.
    if base.contains("openrouter.ai") {
        get("key").await?;
    }
    let answer: Answer = read_json(get("models?output_modalities=all").await?, MAX_TEXT_BYTES).await?;
    let videos = if base == crate::settings::openrouter() {
        video_prices(get("videos/models").await).await
    } else {
        BTreeMap::new()
    };
    Ok(answer
        .data
        .into_iter()
        .map(|item| {
            let (takes, makes) =
                item.architecture.map(|a| (a.input_modalities, a.output_modalities)).unwrap_or_default();
            let has = |kind: &str| makes.is_empty() || makes.iter().any(|made| made == kind);
            ModelInfo {
                makes_text: has("text")
                    && (makes.is_empty() || !(has("image") || has("audio") || has("video"))),
                makes_images: has("image"),
                makes_audio: has("audio"),
                makes_video: has("video"),
                // «:batch» принимает только пачки, на запрос расшифровки они не отвечают.
                makes_transcripts: has("transcription") && !item.id.ends_with(":batch"),
                takes_images: takes.is_empty() || takes.iter().any(|taken| taken == "image"),
                price: if has("transcription") && !makes.is_empty() {
                    hour_price(&item.pricing)
                } else if has("video") && !makes.is_empty() {
                    videos.get(&item.id).cloned()
                } else {
                    let is_unknown = |kind, own| has(kind) && number(&item.pricing[own]).is_none();
                    let is_guess = !makes.is_empty()
                        && (is_unknown("audio", "request") || is_unknown("image", "image_output"));
                    // Музыку и картинки продают не за слова: ноль за слова ещё не значит «бесплатно».
                    price(&item.pricing).filter(|price| !is_guess || price != FREE)
                },
                name: item.name.unwrap_or_else(|| item.id.clone()),
                id: item.id,
            }
        })
        .collect())
}

/// Цена секунды лежит в отдельном списке. Без него модели остаются без цены, а не пропадают.
async fn video_prices(answer: Result<Response, LlmError>) -> BTreeMap<String, String> {
    let list = async { read_json::<Value>(answer?, MAX_TEXT_BYTES).await }.await.unwrap_or_default();
    list["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| Some((model["id"].as_str()?.to_owned(), second_price(&model["pricing_skus"])?)))
        .collect()
}

fn second_price(skus: &Value) -> Option<String> {
    let of_second = |(name, value): (&String, &Value)| {
        let in_dollars = ["duration_seconds", "video_output_seconds"];
        let in_cents = ["cents_per_video_output_second", "cents_per_second_output"];
        let starts = |names: [&str; 2]| names.iter().any(|start| name.starts_with(start));
        let value = number(value)?;
        if starts(in_dollars) { Some(value) } else { starts(in_cents).then_some(value / 100.0) }
    };
    let prices: Vec<f64> = skus.as_object()?.iter().filter_map(of_second).collect();
    let low = prices.iter().copied().reduce(f64::min)?;
    let (low, high) = (dollars(low), dollars(prices.iter().copied().fold(low, f64::max)));
    Some(if low == high {
        format!("${low} за секунду")
    } else {
        format!("${low}–{high} за секунду")
    })
}

const FREE: &str = "бесплатно";

/// Речь считают по секундам. У кого счёт по словам или другая единица, цену не угадываем.
fn hour_price(pricing: &Value) -> Option<String> {
    let (second, answered) = (number(&pricing["prompt"])?, number(&pricing["completion"])?);
    if second == 0.0 && answered == 0.0 {
        return Some(FREE.into());
    }
    (answered == 0.0 && second > 0.0 && second < 0.001)
        .then(|| format!("${} за час", dollars(second * 3600.0)))
}

fn price(pricing: &Value) -> Option<String> {
    let of = |name: &str| number(&pricing[name]);
    let paid = |name: &str| of(name).filter(|price| *price > 0.0);
    if let Some(request) = paid("request") {
        return Some(format!("${} за запрос", dollars(request)));
    }
    if let Some(image) = paid("image_output") {
        return Some(format!("${} за млн", dollars(image * 1e6)));
    }
    let (asked, answered) = (of("prompt")?, of("completion")?);
    // Отрицательная цена у моделей, которые сами выбирают, кому передать запрос.
    if asked < 0.0 || answered < 0.0 {
        return None;
    }
    if asked == 0.0 && answered == 0.0 {
        return Some(FREE.into());
    }
    Some(format!("${} / ${} за млн", dollars(asked * 1e6), dollars(answered * 1e6)))
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok()).filter(|number| number.is_finite())
}

fn dollars(price: f64) -> String {
    let text = if price < 0.1 { format!("{price:.3}") } else { format!("{price:.2}") };
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[derive(Default)]
struct Streamed {
    text: String,
    reasoning: String,
    reasoning_details: Vec<Value>,
    calls: BTreeMap<u64, Call>,
    last_call: Option<u64>,
}

impl Streamed {
    fn take(&mut self, delta: &Value, on_text: &mut impl FnMut(&str)) {
        if let Some(text) = delta["content"].as_str().filter(|text| !text.is_empty()) {
            self.text.push_str(text);
            on_text(text);
        }
        if let Some(reasoning) = delta["reasoning"].as_str().filter(|text| !text.is_empty()) {
            self.reasoning.push_str(reasoning);
        }
        for item in delta["reasoning_details"].as_array().into_iter().flatten() {
            merge_reasoning_detail(&mut self.reasoning_details, item);
        }
        for (pos, piece) in delta["tool_calls"].as_array().into_iter().flatten().enumerate() {
            let key = self.call_key(pos, piece);
            self.last_call = Some(key);
            let call = self.calls.entry(key).or_default();
            if let Some(id) = piece["id"].as_str().filter(|id| !id.is_empty()) {
                call.id = id.into();
            }
            if let Some(name) = piece["function"]["name"].as_str()
                && !name.is_empty()
                && (call.name.is_empty() || call.name != name)
            {
                call.name.push_str(name);
            }
            if let Some(arguments) = piece["function"]["arguments"].as_str() {
                call.arguments.push_str(arguments);
            }
        }
    }

    fn call_key(&self, pos: usize, piece: &Value) -> u64 {
        if let Some(index) = piece["index"].as_u64() {
            return index;
        }
        if let Some(id) = piece["id"].as_str().filter(|id| !id.is_empty())
            && let Some((&key, _)) = self.calls.iter().find(|(_, call)| call.id == id)
        {
            return key;
        }
        let next = self.calls.keys().next_back().map_or(0, |key| key + 1);
        let no_id = piece["id"].as_str().is_none_or(str::is_empty);
        let no_name = piece["function"]["name"].as_str().is_none_or(str::is_empty);
        if pos == 0
            && no_id
            && let Some(last) = self.last_call
            && (no_name || self.calls.get(&last).is_some_and(|call| call.name.is_empty()))
        {
            return last;
        }
        next
    }

    fn reply(self) -> Reply {
        let mut calls: Vec<Call> = self.calls.into_values().filter(|call| !call.name.is_empty()).collect();
        let mut used: std::collections::HashSet<String> =
            calls.iter().filter(|call| !call.id.is_empty()).map(|call| call.id.clone()).collect();
        let mut next = 1_usize;
        for call in &mut calls {
            if call.id.is_empty() {
                loop {
                    let candidate = format!("call_{next}");
                    next += 1;
                    if used.insert(candidate.clone()) {
                        call.id = candidate;
                        break;
                    }
                }
            }
        }
        Reply { text: self.text, reasoning: self.reasoning, reasoning_details: self.reasoning_details, calls }
    }
}

fn merge_reasoning_detail(details: &mut Vec<Value>, incoming: &Value) {
    let Some(inc) = incoming.as_object() else {
        details.push(incoming.clone());
        return;
    };
    let same = |item: &Value| -> bool {
        let Some(old) = item.as_object() else { return false };
        let Some(idx) = inc.get("index").and_then(Value::as_u64) else { return false };
        if old.get("index").and_then(Value::as_u64) != Some(idx) {
            return false;
        }
        let same_str =
            |key: &str| match (old.get(key).and_then(Value::as_str), inc.get(key).and_then(Value::as_str)) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
        same_str("type") && same_str("id")
    };
    let Some(existing) = details.iter_mut().find(|item| same(item)).and_then(Value::as_object_mut) else {
        details.push(incoming.clone());
        return;
    };
    for (key, value) in inc {
        if matches!(key.as_str(), "text" | "summary" | "thinking" | "data")
            && let Some(more) = value.as_str()
            && let Some(Value::String(prev)) = existing.get_mut(key)
        {
            prev.push_str(more);
        } else if !value.is_null() || !existing.contains_key(key) {
            existing.insert(key.clone(), value.clone());
        }
    }
}

/// После ошибки сервера запрос всё ещё могли выполнить и посчитать.
pub(crate) fn was_free(status: StatusCode) -> bool {
    status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT
}

async fn read_stream(
    mut response: Response,
    max_bytes: usize,
    charge: &mut Charge,
    mut on_delta: impl FnMut(&Value),
) -> Result<(), LlmError> {
    let mut waiting = Vec::new();
    let mut size = 0;
    let mut finished = false;
    let mut truncated = false;
    while let Some(piece) = timeout(IDLE_LIMIT, response.chunk()).await.map_err(|_| LlmError::Timeout)?? {
        size += piece.len();
        if size > max_bytes {
            return Err(LlmError::Unreadable);
        }
        let mut searched = waiting.len();
        waiting.extend_from_slice(&piece);
        while let Some(end) = waiting[searched..].iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = waiting.drain(..=searched + end).collect();
            searched = 0;
            let Some(data) = line.trim_ascii().strip_prefix(b"data:") else { continue };
            let data = data.trim_ascii();
            if data.is_empty() {
                continue;
            }
            if data == b"[DONE]" {
                return if truncated { Err(LlmError::Truncated) } else { Ok(()) };
            }
            let chunk: Value = serde_json::from_slice(data).map_err(|_| LlmError::Unreadable)?;
            // Цену присылают последним куском, бывает и вместе с ошибкой.
            charge.price(cost(&chunk["usage"]["cost"]));
            if let Some(error) = chunk.get("error").filter(|error| !error.is_null()) {
                return Err(body_error(error["code"].as_u64().unwrap_or(502) as u16, error));
            }
            let choice = &chunk["choices"][0];
            on_delta(&choice["delta"]);
            let reason = choice["finish_reason"].as_str();
            finished |= reason.is_some();
            truncated |= reason == Some("length");
        }
    }
    // Часть совместимых сервисов закрывает поток без [DONE].
    if finished { if truncated { Err(LlmError::Truncated) } else { Ok(()) } } else { Err(LlmError::Network) }
}

fn retry_after(response: &Response) -> u64 {
    response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .unwrap_or(3)
        .min(30)
}

async fn refusal(response: Response) -> LlmError {
    let status = response.status();
    let body: Value = read_json(response, 1 << 20).await.unwrap_or_default();
    body_error(status.as_u16(), &body["error"])
}

fn body_error(status: u16, error: &Value) -> LlmError {
    match StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY) {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => LlmError::Key,
        StatusCode::PAYMENT_REQUIRED => LlmError::Money,
        StatusCode::TOO_MANY_REQUESTS => LlmError::Rate,
        StatusCode::REQUEST_TIMEOUT => LlmError::Timeout,
        status if status.is_server_error() => LlmError::Server(status.as_u16()),
        // У Ollama ошибка это просто строка.
        _ => match error["message"].as_str().or(error.as_str()) {
            Some(message) => LlmError::Refused(message.chars().take(200).collect()),
            None => LlmError::Server(status),
        },
    }
}

async fn read_bytes(mut response: Response, max_bytes: usize) -> Result<Vec<u8>, LlmError> {
    let mut body = Vec::new();
    while let Some(piece) = timeout(IDLE_LIMIT, response.chunk()).await.map_err(|_| LlmError::Timeout)?? {
        if body.len() + piece.len() > max_bytes {
            return Err(LlmError::Unreadable);
        }
        body.extend_from_slice(&piece);
    }
    Ok(body)
}

pub(crate) async fn read_json<T: serde::de::DeserializeOwned>(
    response: Response,
    max_bytes: usize,
) -> Result<T, LlmError> {
    let body = read_bytes(response, max_bytes).await?;
    serde_json::from_slice(&body).map_err(|_| LlmError::Unreadable)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn video(answers: &[(u16, &str)]) -> (Result<Vec<u8>, LlmError>, Vec<String>) {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let llm = Llm {
            http: http(),
            base,
            key: "key".into(),
            model: "model".into(),
            name: "model".into(),
            meter: None,
            consent: None,
        };
        let serve = async {
            let mut asked = Vec::new();
            for (status, body) in answers {
                let (mut peer, _) = server.accept().await.unwrap();
                let mut request = [0; 4096];
                let size = peer.read(&mut request).await.unwrap();
                let line = String::from_utf8_lossy(&request[..size]);
                asked.push(line.split(" HTTP").next().unwrap_or_default().to_owned());
                let head =
                    format!("HTTP/1.1 {status} x\r\nconnection: close\r\ncontent-length: {}", body.len());
                peer.write_all(format!("{head}\r\n\r\n{body}").as_bytes()).await.unwrap();
            }
            asked
        };
        let made = async {
            let id = llm.order_video("sea", None, 5).await?;
            llm.video(&id).await
        };
        tokio::join!(made, serve)
    }

    #[test]
    fn prices_of_different_kinds_read_the_same_way() {
        let text = json!({ "prompt": "0.0000015", "completion": "0.0000075" });
        assert_eq!(price(&text).unwrap(), "$1.5 / $7.5 за млн");
        assert_eq!(
            price(&json!({ "prompt": "0", "completion": "0", "request": "0.1" })).unwrap(),
            "$0.1 за запрос"
        );
        assert_eq!(price(&json!({ "prompt": "-1", "completion": "-1" })), None);
        assert_eq!(price(&Value::Null), None);
        let seconds = json!({ "duration_seconds_720p": "0.069504", "input_video_seconds": "9", "duration_seconds": "0.104" });
        assert_eq!(second_price(&seconds).unwrap(), "$0.07–0.1 за секунду");
        assert_eq!(second_price(&json!({ "cents_per_second_output": "40" })).unwrap(), "$0.4 за секунду");
        assert_eq!(second_price(&json!({ "video_tokens": "0.0000047" })), None);
        let speech = json!({ "prompt": "0.0000555555555556", "completion": "0" });
        assert_eq!(hour_price(&speech).unwrap(), "$0.2 за час");
        assert_eq!(hour_price(&json!({ "prompt": "0.1", "completion": "0" })), None);
        assert_eq!(hour_price(&json!({ "prompt": "0.0000025", "completion": "0.00001" })), None);
    }

    #[tokio::test]
    async fn a_paid_video_survives_a_hiccup_and_is_ordered_once() {
        let (made, asked) = video(&[
            (202, r#"{"id":"job"}"#),
            (503, "{}"),
            (200, r#"{"status":"in_progress"}"#),
            (200, r#"{"status":"completed"}"#),
            (409, "{}"),
            (200, r#"{"status":"completed"}"#),
            (200, "mp4"),
        ])
        .await;
        assert_eq!(made.unwrap(), b"mp4");
        assert_eq!(asked.iter().filter(|line| line.starts_with("POST")).count(), 1);
        assert_eq!(asked.last().unwrap(), "GET /videos/job/content");
    }

    #[test]
    fn an_order_number_cannot_leave_its_address() {
        assert!(is_order("gen-vid_01A"));
        for bad in ["", "..", "../key", "job/../../key", "job?x=1", "job%2F.."] {
            assert!(!is_order(bad), "{bad}");
        }
    }

    #[test]
    fn crooked_citations_are_skipped() {
        for bad in [json!({}), json!({ "annotations": null }), json!({ "annotations": "https://a.example" })]
        {
            assert!(citations(&bad).is_empty(), "{bad}");
        }
        let message = json!({ "content": "https://evil.example", "annotations": [
            null, 7, "https://a.example", { "type": 1 }, { "type": "url_citation" },
            { "type": "url_citation", "url_citation": "https://b.example" },
            { "type": "url_citation", "url_citation": { "url": ["https://c.example"] } },
            { "type": "file", "file": { "url": "https://d.example" } },
            { "type": "url_citation", "url_citation": { "url": "https://shop.example/a" } },
            { "type": "web_search_citation", "web_search_citation": { "url": "https://shop.example/b" } },
        ] });
        assert_eq!(citations(&message), ["https://shop.example/a", "https://shop.example/b"]);
    }

    #[tokio::test]
    async fn a_failed_video_tells_why() {
        let (made, _) =
            video(&[(202, r#"{"id":"job"}"#), (200, r#"{"status":"failed","error":"no faces"}"#)]).await;
        assert!(matches!(made, Err(LlmError::Refused(reason)) if reason == "no faces"));
    }

    #[test]
    fn streamed_keeps_reasoning_details_and_assigns_missing_tool_ids() {
        let mut streamed = Streamed::default();
        let mut out = String::new();
        streamed.take(
            &json!({
                "reasoning": "Шаг 1. ",
                "reasoning_details": [
                    { "index": 0, "type": "reasoning.text", "text": "Думаю " },
                    { "index": 1, "type": "reasoning.encrypted", "format": "google-gemini-v1", "data": "sig_xyz" }
                ],
                "tool_calls": [
                    { "function": { "name": "search", "arguments": "{\"query\":" } }
                ]
            }),
            &mut |text| out.push_str(text),
        );
        streamed.take(
            &json!({
                "reasoning": "Шаг 2.",
                "reasoning_details": [
                    { "index": 0, "type": "reasoning.text", "text": "дальше", "signature": "anth_sig" }
                ],
                "tool_calls": [
                    { "function": { "name": "search", "arguments": "\"шарфы\"}" } }
                ]
            }),
            &mut |text| out.push_str(text),
        );
        streamed.take(
            &json!({
                "content": "Ищу.",
                "tool_calls": [
                    { "id": "", "function": { "name": "read_page", "arguments": "{\"url\":\"https://a.example\"}" } }
                ]
            }),
            &mut |text| out.push_str(text),
        );
        let reply = streamed.reply();
        assert_eq!(out, "Ищу.");
        assert_eq!(reply.text, "Ищу.");
        assert_eq!(reply.reasoning, "Шаг 1. Шаг 2.");
        assert_eq!(reply.reasoning_details.len(), 2);
        assert_eq!(reply.reasoning_details[0]["text"], "Думаю дальше");
        assert_eq!(reply.reasoning_details[0]["signature"], "anth_sig");
        assert_eq!(reply.reasoning_details[1]["data"], "sig_xyz");
        assert_eq!(reply.calls.len(), 2);
        assert_eq!(reply.calls[0].id, "call_1");
        assert_eq!(reply.calls[0].name, "search");
        assert_eq!(reply.calls[0].arguments, "{\"query\":\"шарфы\"}");
        assert_eq!(reply.calls[1].id, "call_2");
        assert_eq!(reply.calls[1].name, "read_page");
    }

    #[tokio::test]
    async fn sse_skips_empty_data_and_rejects_length_truncation() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let llm = Llm {
            http: http(),
            base,
            key: "key".into(),
            model: "model".into(),
            name: "model".into(),
            meter: None,
            consent: None,
        };
        let sse = |body: String| {
            let server = &server;
            async move {
                let (mut peer, _) = server.accept().await.unwrap();
                let mut req = [0; 2048];
                let _ = peer.read(&mut req).await.unwrap();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: text/event-stream\r\ncontent-length: {}",
                    body.len()
                );
                peer.write_all(format!("{head}\r\n\r\n{body}").as_bytes()).await.unwrap();
            }
        };

        let ok_body = format!(
            "data:\n\ndata:   \n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({ "choices": [{ "delta": { "content": "Готово" } }] }),
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }),
        );
        let (res, _) = tokio::join!(llm.chat(&[], &[], |_| {}), sse(ok_body));
        assert_eq!(res.unwrap().text, "Готово");

        let trunc_body = format!(
            "data:\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({ "choices": [{ "delta": { "content": "Начало" } }] }),
            json!({ "choices": [{ "delta": {}, "finish_reason": "length" }] }),
        );
        let (res, _) = tokio::join!(llm.chat(&[], &[], |_| {}), sse(trunc_body));
        assert!(matches!(res, Err(LlmError::Truncated)));
    }
}
