use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use reqwest::Url;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

use crate::keys;
use crate::llm::{http, read_json};
use crate::settings::openrouter;

// Код OpenRouter живёт десять минут.
const LIMIT: Duration = Duration::from_secs(600);
const MAX_REQUEST_BYTES: usize = 16 << 10;

/// Ждёт браузер на адресе этого компьютера. Код без `verifier` бесполезен, а он отсюда не уходит.
pub(crate) struct Callback {
    listener: TcpListener,
    /// Отказ тоже приходит со `state`. OpenRouter его не возвращает.
    signs_refusal: bool,
    pub port: u16,
    pub verifier: String,
    pub state: String,
}

impl Callback {
    pub async fn listen(signs_refusal: bool) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        Ok(Self { listener, signs_refusal, port, verifier: secret()?, state: secret()? })
    }

    pub fn challenge(&self) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&self.verifier))
    }

    /// Код из браузера или слово, которым сайт объяснил отказ.
    pub async fn code(&self) -> Result<Result<String, String>> {
        timeout(LIMIT, self.wait()).await.map_err(|_| anyhow!("Вход не завершён"))?
    }
}

/// Вход через браузер вместо ключа: OpenRouter возвращает код на адрес этого компьютера.
pub struct Login {
    callback: Callback,
    pub url: String,
}

impl Login {
    pub async fn start() -> Result<Self> {
        let callback = Callback::listen(false).await?;
        let service = openrouter();
        let site = service.trim_end_matches("/v1").trim_end_matches("/api");
        let url = Url::parse_with_params(
            &format!("{site}/auth"),
            [
                ("callback_url", format!("http://localhost:{}/callback", callback.port).as_str()),
                ("code_challenge", &callback.challenge()),
                ("code_challenge_method", "S256"),
                ("key_label", "lasysmm"),
                ("state", &callback.state),
            ],
        )?;
        Ok(Self { callback, url: url.into() })
    }

    pub async fn finish(self) -> Result<String> {
        let code = self.callback.code().await?.map_err(|_| anyhow!("Вход отменён в браузере"))?;
        let answer = http()
            .post(format!("{}/auth/keys", openrouter()))
            .timeout(Duration::from_secs(40))
            .json(&json!({
                "code": code,
                "code_verifier": self.callback.verifier,
                "code_challenge_method": "S256",
            }))
            .send()
            .await
            .map_err(|_| anyhow!("Нет связи с OpenRouter"))?;
        ensure!(answer.status().is_success(), "OpenRouter не подтвердил вход");
        let answer: Value = read_json(answer, 64 << 10).await?;
        answer["key"].as_str().and_then(keys::clean).ok_or_else(|| anyhow!("OpenRouter не прислал ключ"))
    }
}

impl Callback {
    async fn wait(&self) -> Result<Result<String, String>> {
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            // Браузер открывает и пустые соединения про запас.
            let Ok(Some(request)) = timeout(Duration::from_secs(2), read_request(&mut stream)).await else {
                continue;
            };
            let came = came(&request, &self.state, self.signs_refusal);
            let text = match &came {
                Came::Code(_) => "Готово. Вернитесь в lasysmm, это окно можно закрыть.",
                Came::Refusal(_) => "Вход отменён. Вернитесь в lasysmm.",
                Came::Other => "",
            };
            answer(&mut stream, text).await;
            match came {
                Came::Code(code) => return Ok(Ok(code)),
                Came::Refusal(why) => return Ok(Err(why)),
                Came::Other => {}
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Came {
    Code(String),
    Refusal(String),
    Other,
}

fn came(request: &str, state: &str, signs_refusal: bool) -> Came {
    let mut words = request.split(' ');
    let (Some("GET"), Some(path)) = (words.next(), words.next()) else { return Came::Other };
    let Ok(url) = Url::parse("http://localhost").and_then(|base| base.join(path)) else { return Came::Other };
    if url.path() != "/callback" {
        return Came::Other;
    }
    let mut given: HashMap<_, _> = url.query_pairs().into_owned().collect();
    let is_ours = given.get("state").is_some_and(|got| got == state);
    match (given.remove("error"), given.remove("code")) {
        (Some(why), _) if is_ours || !signs_refusal => Came::Refusal(why),
        (None, Some(code)) if is_ours => Came::Code(code),
        _ => Came::Other,
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<String> {
    let mut request = Vec::new();
    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
        let read = stream.read_buf(&mut request).await.ok()?;
        if read == 0 || request.len() > MAX_REQUEST_BYTES {
            return None;
        }
    }
    String::from_utf8(request).ok()
}

async fn answer(stream: &mut TcpStream, text: &str) {
    let status = if text.is_empty() { "404 Not Found" } else { "200 OK" };
    let page = format!(
        "<!doctype html><html lang=ru><meta charset=utf-8><title>lasysmm</title>\
         <body style=\"font:18px system-ui;margin:20vh auto;text-align:center\">{text}"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        page.len()
    );
    let _ = stream.write_all((head + &page).as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn secret() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow!("Система не дала случайных чисел"))?;
    Ok(BASE64_URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::{Came, came};

    #[test]
    fn a_code_counts_only_with_the_state_of_this_login() {
        let ask =
            |path: &str| came(&format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n"), "mine", false);
        assert_eq!(ask("/callback?code=a%2Bb&state=mine"), Came::Code("a+b".into()));
        for other in
            ["/callback?code=a&state=theirs", "/callback?code=a", "/favicon.ico", "/x?code=a&state=mine"]
        {
            assert_eq!(ask(other), Came::Other, "{other}");
        }
        assert_eq!(ask("/callback?error=access_denied"), Came::Refusal("access_denied".into()));
        assert_eq!(came("GET /callback?error=x HTTP/1.1\r\n\r\n", "mine", true), Came::Other);
        assert_eq!(came("POST /callback?code=a&state=mine HTTP/1.1\r\n\r\n", "mine", false), Came::Other);
    }
}
