use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

use crate::keys;
use crate::settings::Model;

const MAX_ATTEMPTS: u32 = 4;
const IDLE_LIMIT: Duration = Duration::from_secs(180);
const MEDIA_LIMIT: Duration = Duration::from_secs(600);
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
    #[error("{0}")]
    Keychain(String),
}

impl LlmError {
    pub fn needs_settings(&self) -> bool {
        matches!(self, Self::NoModel | Self::Key | Self::Money | Self::Keychain(_))
    }
}

impl From<reqwest::Error> for LlmError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() { Self::Timeout } else { Self::Network }
    }
}

pub struct Llm {
    http: Client,
    base: String,
    key: String,
    model: String,
}

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<Call>,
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
}

fn http() -> Client {
    Client::builder()
        .connect_timeout(Duration::from_secs(20))
        // Перенаправление увело бы ключ на чужой адрес.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

impl Llm {
    pub fn of(model: Option<&Model>) -> Result<Self, LlmError> {
        let model = model.ok_or(LlmError::NoModel)?;
        let key = keys::read(&model.service)
            .map_err(|error| LlmError::Keychain(error.to_string()))?
            .ok_or(LlmError::Key)?;
        Ok(Self { http: http(), base: model.service.clone(), key, model: model.id.clone() })
    }

    /// Платный запрос повторяется сам, только если отказ точно ничего не стоил.
    async fn post(&self, path: &str, body: &Value) -> Result<Response, LlmError> {
        let mut attempt = 1;
        loop {
            let sent =
                self.http.post(format!("{}/{path}", self.base)).bearer_auth(&self.key).json(body).send();
            let (error, wait) = match timeout(MEDIA_LIMIT, sent).await {
                Err(_) => return Err(LlmError::Timeout),
                Ok(Ok(response)) if response.status().is_success() => return Ok(response),
                Ok(Ok(response)) => {
                    let wait = retry_after(&response);
                    match refusal(response).await {
                        LlmError::Rate => (LlmError::Rate, wait),
                        error => return Err(error),
                    }
                }
                Ok(Err(error)) if error.is_connect() => (LlmError::Offline, 2),
                Ok(Err(error)) => return Err(error.into()),
            };
            if attempt == MAX_ATTEMPTS {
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
        mut on_text: impl FnMut(&str),
    ) -> Result<Reply, LlmError> {
        let mut body = json!({ "model": self.model, "messages": messages, "stream": true });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        let response = self.post("chat/completions", &body).await?;
        let mut streamed = Streamed::default();
        read_stream(response, MAX_TEXT_BYTES, |delta| {
            streamed.take(delta, &mut on_text);
        })
        .await?;
        Ok(streamed.reply())
    }

    /// Ищет сам OpenRouter, отдельный ключ не нужен.
    pub async fn search(&self, query: &str) -> Result<String, LlmError> {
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
        let answer: Value = read_json(self.post("chat/completions", &body).await?, MAX_TEXT_BYTES).await?;
        // Без этой отметки поиска не было, и ответ модель сочинила.
        let used = &answer["usage"]["server_tool_use_details"];
        let is_found = ["web_search_requests", "tool_calls_executed"]
            .iter()
            .any(|count| used[count].as_u64().is_some_and(|count| count > 0));
        match answer["choices"][0]["message"]["content"].as_str() {
            Some(text) if is_found => Ok(text.into()),
            _ => Err(LlmError::Refused("поиск не сработал".into())),
        }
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
        let response = self.post("images", &body).await?;
        let answer: Value = read_json(response, MAX_MEDIA_BYTES).await?;
        answer["data"][0]["b64_json"]
            .as_str()
            .and_then(|text| BASE64_STANDARD.decode(text).ok())
            .ok_or(LlmError::Unreadable)
    }

    pub async fn music(&self, prompt: &str) -> Result<Vec<u8>, LlmError> {
        let body = json!({
            "model": self.model,
            "messages": [{ "role": "user", "content": prompt }],
            "modalities": ["text", "audio"],
            "stream": true,
        });
        let response = self.post("chat/completions", &body).await?;
        let mut sound = Vec::new();
        let mut is_broken = false;
        read_stream(response, MAX_MEDIA_BYTES, |delta| {
            // Каждый кусок закодирован отдельно, склеивать base64 нельзя.
            if let Some(data) = delta["audio"]["data"].as_str() {
                match BASE64_STANDARD.decode(data) {
                    Ok(bytes) => sound.extend(bytes),
                    Err(_) => is_broken = true,
                }
            }
        })
        .await?;
        if sound.is_empty() || is_broken { Err(LlmError::Unreadable) } else { Ok(sound) }
    }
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
    }
    #[derive(Deserialize)]
    struct Architecture {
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
    Ok(answer
        .data
        .into_iter()
        .map(|item| {
            let makes = item.architecture.map(|a| a.output_modalities).unwrap_or_default();
            let has = |kind: &str| makes.is_empty() || makes.iter().any(|made| made == kind);
            ModelInfo {
                makes_text: has("text") && (makes.is_empty() || !(has("image") || has("audio"))),
                makes_images: has("image"),
                makes_audio: has("audio"),
                name: item.name.unwrap_or_else(|| item.id.clone()),
                id: item.id,
            }
        })
        .collect())
}

#[derive(Default)]
struct Streamed {
    text: String,
    calls: BTreeMap<u64, Call>,
}

impl Streamed {
    fn take(&mut self, delta: &Value, on_text: &mut impl FnMut(&str)) {
        if let Some(text) = delta["content"].as_str().filter(|text| !text.is_empty()) {
            self.text.push_str(text);
            on_text(text);
        }
        for piece in delta["tool_calls"].as_array().into_iter().flatten() {
            let call = self.calls.entry(piece["index"].as_u64().unwrap_or(0)).or_default();
            if let Some(id) = piece["id"].as_str().filter(|id| !id.is_empty()) {
                call.id = id.into();
            }
            if let Some(name) = piece["function"]["name"].as_str() {
                call.name.push_str(name);
            }
            if let Some(arguments) = piece["function"]["arguments"].as_str() {
                call.arguments.push_str(arguments);
            }
        }
    }

    fn reply(self) -> Reply {
        Reply {
            text: self.text,
            calls: self.calls.into_values().filter(|call| !call.name.is_empty()).collect(),
        }
    }
}

async fn read_stream(
    mut response: Response,
    max_bytes: usize,
    mut on_delta: impl FnMut(&Value),
) -> Result<(), LlmError> {
    let mut waiting = Vec::new();
    let mut size = 0;
    let mut finished = false;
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
            if data == b"[DONE]" {
                return Ok(());
            }
            let chunk: Value = serde_json::from_slice(data).map_err(|_| LlmError::Unreadable)?;
            if let Some(error) = chunk.get("error").filter(|error| !error.is_null()) {
                return Err(body_error(error["code"].as_u64().unwrap_or(502) as u16, error));
            }
            let choice = &chunk["choices"][0];
            on_delta(&choice["delta"]);
            finished |= choice["finish_reason"].is_string();
        }
    }
    // Часть совместимых сервисов закрывает поток без [DONE].
    if finished { Ok(()) } else { Err(LlmError::Network) }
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
        _ => match error["message"].as_str() {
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

async fn read_json<T: serde::de::DeserializeOwned>(
    response: Response,
    max_bytes: usize,
) -> Result<T, LlmError> {
    let body = read_bytes(response, max_bytes).await?;
    serde_json::from_slice(&body).map_err(|_| LlmError::Unreadable)
}
