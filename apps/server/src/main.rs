mod meta;
mod publish;
mod store;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use axum::extract::{DefaultBodyLimit, Multipart, Path as Part, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::meta::Meta;
use crate::store::{Kind, Kit, Store};

const MAX_UPLOAD: usize = 320 << 20;
const MAX_FILES: usize = 10;

pub struct Server {
    pub store: Store,
    pub meta: Meta,
    pub public_url: String,
    pub media: PathBuf,
    key: String,
}

type Shared = State<Arc<Server>>;

struct Failure(StatusCode, String);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        tracing::error!(error = format!("{:#}", error.into()), "запрос не выполнен");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "Сервер споткнулся, подробности в его журнале".into())
    }
}

fn refuse<T>(status: StatusCode, text: &str) -> Result<T, Failure> {
    Err(Failure(status, text.into()))
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64)
}

fn random() -> Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("нет случайных чисел"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let need = |name: &str| std::env::var(name).with_context(|| format!("не задана {name}"));
    let key = need("LASYSMM_SERVER_KEY")?;
    if key.len() < 16 {
        bail!("LASYSMM_SERVER_KEY короче 16 знаков");
    }
    let public_url = need("PUBLIC_URL")?.trim_end_matches('/').to_owned();
    let data = PathBuf::from(std::env::var("DATA_DIR").unwrap_or_else(|_| "data".into()));
    let media = data.join("media");
    std::fs::create_dir_all(&media)?;
    let server = Arc::new(Server {
        store: Store::open(&data.join("server.db"))?,
        meta: Meta::from_env(&public_url)?,
        public_url,
        media,
        key,
    });

    tokio::spawn(publish::run(server.clone()));

    let private = Router::new()
        .route("/accounts", get(accounts))
        .route("/login", post(login))
        .route("/login/{state}", get(login_result))
        .route("/posts", get(posts))
        .route("/posts/{id}", put(put_post).patch(move_post).delete(delete_post))
        .route("/posts/{id}/retry", post(retry))
        .route("/insta/{username}", get(insta))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD))
        .layer(middleware::from_fn_with_state(server.clone(), check_key));
    let app = private
        .merge(
            Router::new()
                .route("/", get(async || "ok"))
                .route("/callback", get(callback))
                .route("/media/{folder}/{name}", get(file)),
        )
        .with_state(server);
    let address = std::env::var("LISTEN").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    tracing::info!(address, "сервер слушает");
    let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            // Так его останавливает docker.
            tokio::select! {
                _ = stop.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        })
        .await?;
    Ok(())
}

async fn check_key(State(server): Shared, request: Request, next: Next) -> Response {
    let given = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
        .unwrap_or_default();
    if is_same(given, &server.key) {
        next.run(request).await
    } else {
        Failure(StatusCode::UNAUTHORIZED, "Ключ сервера не подошёл".into()).into_response()
    }
}

// Время сравнения не выдаёт, сколько знаков угадано.
fn is_same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

async fn accounts(State(server): Shared) -> Result<Json<Value>, Failure> {
    Ok(Json(json!(server.store.accounts()?)))
}

#[derive(Deserialize)]
struct AskedLogin {
    can_publish: bool,
}

async fn login(State(server): Shared, Json(asked): Json<AskedLogin>) -> Result<Json<Value>, Failure> {
    let state = random()?;
    server.store.add_login(&state, asked.can_publish, now())?;
    let url = server.meta.login_url(&state, asked.can_publish);
    Ok(Json(json!({ "state": state, "url": url })))
}

async fn login_result(State(server): Shared, Part(state): Part<String>) -> Result<Json<Value>, Failure> {
    match server.store.login_result(&state)? {
        Some((accounts, error)) => Ok(Json(json!({ "accounts": accounts, "error": error }))),
        None => refuse(StatusCode::NOT_FOUND, "Такого входа нет"),
    }
}

#[derive(Deserialize)]
struct Callback {
    #[serde(default)]
    code: String,
    #[serde(default)]
    state: String,
}

async fn callback(State(server): Shared, Query(back): Query<Callback>) -> Result<Html<String>, Failure> {
    let page = |text: &str| {
        Html(format!(
            "<!doctype html><meta charset=utf-8><title>lasysmm</title>\
             <body style='font:18px system-ui;margin:20vh auto;max-width:28em;text-align:center'>{text}"
        ))
    };
    let Some(can_publish) = server.store.use_login(&back.state, now())? else {
        return refuse(StatusCode::FORBIDDEN, "Ссылка для входа устарела. Начните вход заново");
    };
    if back.code.is_empty() {
        server.store.finish_login(&back.state, &[], "Вход отменён")?;
        return Ok(page("Вход отменён. Можно закрыть вкладку."));
    }
    match server.meta.accounts(&back.code, can_publish).await {
        Ok(accounts) if accounts.is_empty() => {
            let text = "Нет профессионального аккаунта, связанного со страницей Facebook";
            server.store.finish_login(&back.state, &[], text)?;
            Ok(page(text))
        }
        Ok(accounts) => {
            server.store.finish_login(&back.state, &accounts, "")?;
            Ok(page("Готово. Вернитесь в приложение."))
        }
        Err(error) => {
            server.store.finish_login(&back.state, &[], &error.text())?;
            Ok(page("Инстаграм не пустил. Попробуйте ещё раз из приложения."))
        }
    }
}

async fn posts(State(server): Shared) -> Result<Json<Value>, Failure> {
    Ok(Json(json!(server.store.posts()?)))
}

fn is_plain(name: &str) -> bool {
    !name.is_empty() && name.len() <= 80 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

async fn put_post(
    State(server): Shared,
    Part(id): Part<String>,
    form: Multipart,
) -> Result<Json<Value>, Failure> {
    if !is_plain(&id) {
        return refuse(StatusCode::BAD_REQUEST, "Плохой номер поста");
    }
    let folder = random()?;
    let dir = server.media.join(&folder);
    tokio::fs::create_dir_all(&dir).await?;
    let taken = take_post(&server, &id, &folder, &dir, form).await;
    if taken.is_err() {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
    let old = taken?;
    if is_plain(&old) {
        let _ = tokio::fs::remove_dir_all(server.media.join(old)).await;
    }
    Ok(Json(json!({ "ok": true })))
}

async fn take_post(
    server: &Server,
    id: &str,
    folder: &str,
    dir: &Path,
    mut form: Multipart,
) -> Result<String, Failure> {
    let bad = |text: &str| Failure(StatusCode::BAD_REQUEST, text.into());
    let mut kit: Option<Kit> = None;
    let mut files = Vec::new();
    while let Some(mut field) = form.next_field().await.map_err(|_| bad("Файл не дошёл"))? {
        if field.name() == Some("kit") {
            let text = field.text().await.map_err(|_| bad("Файл не дошёл"))?;
            kit = Some(serde_json::from_str(&text).map_err(|_| bad("Комплект не разобрать"))?);
            continue;
        }
        let ext = match field.content_type() {
            Some("image/jpeg") => "jpg",
            Some("video/mp4") => "mp4",
            _ => return Err(bad("Нужен JPEG или MP4")),
        };
        if files.len() == MAX_FILES {
            return Err(bad("Больше 10 кадров нельзя"));
        }
        let name = format!("{}.{ext}", files.len() + 1);
        let mut file = tokio::fs::File::create_new(dir.join(&name)).await?;
        while let Some(piece) = field.chunk().await.map_err(|_| bad("Файл не дошёл"))? {
            file.write_all(&piece).await?;
        }
        file.flush().await?;
        files.push(name);
    }
    let kit = kit.ok_or_else(|| bad("Нет комплекта"))?;
    let is_video = |name: &String| name.ends_with(".mp4");
    let is_right = match kit.kind {
        Kind::Carousel => files.len() >= 2,
        Kind::Reel => files.len() == 1 && files.iter().all(is_video),
        Kind::Post => files.len() == 1 && !files.iter().any(is_video),
        Kind::Story => files.len() == 1,
    };
    if !is_right {
        return Err(bad("Не тот набор файлов"));
    }
    let account = server.store.account(&kit.account)?;
    if !account.is_some_and(|account| account.can_publish) {
        return Err(Failure(StatusCode::CONFLICT, "Аккаунт не подключён для публикации".into()));
    }
    still_ours(server, id).await?;
    match server.store.put_post(id, &kit, folder, &files)? {
        Some(old) => Ok(old),
        None => Err(Failure(StatusCode::CONFLICT, "Пост уже выходит".into())),
    }
}

async fn still_ours(server: &Server, id: &str) -> Result<(), Failure> {
    match publish::is_out(server, id).await? {
        Ok(false) => Ok(()),
        Ok(true) => Err(Failure(StatusCode::CONFLICT, "Пост уже вышел".into())),
        Err(error) => {
            Err(Failure(StatusCode::BAD_GATEWAY, format!("Не узнать, вышел ли пост: {}", error.text())))
        }
    }
}

#[derive(Deserialize)]
struct Move {
    due_at: i64,
}

async fn move_post(
    State(server): Shared,
    Part(id): Part<String>,
    Json(asked): Json<Move>,
) -> Result<Json<Value>, Failure> {
    if server.store.post(&id)?.is_none() {
        return refuse(StatusCode::NOT_FOUND, "Сервер не знает об этом посте");
    }
    if server.store.move_post(&id, asked.due_at)? {
        Ok(Json(json!({ "ok": true })))
    } else {
        refuse(StatusCode::CONFLICT, "Пост уже выходит или вышел")
    }
}

async fn delete_post(State(server): Shared, Part(id): Part<String>) -> Result<Json<Value>, Failure> {
    still_ours(&server, &id).await?;
    match server.store.delete_post(&id)? {
        Some(folder) => {
            let _ = tokio::fs::remove_dir_all(server.media.join(folder)).await;
            Ok(Json(json!({ "ok": true })))
        }
        None if server.store.post(&id)?.is_none() => Ok(Json(json!({ "ok": true }))),
        None => refuse(StatusCode::CONFLICT, "Пост уже выходит или вышел"),
    }
}

async fn retry(State(server): Shared, Part(id): Part<String>) -> Result<Json<Value>, Failure> {
    if server.store.retry(&id, now())? {
        Ok(Json(json!({ "ok": true })))
    } else {
        refuse(StatusCode::CONFLICT, "Повторять нечего")
    }
}

async fn insta(State(server): Shared, Part(username): Part<String>) -> Result<Json<Value>, Failure> {
    let is_name = !username.is_empty()
        && username.len() <= 30
        && username.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_');
    if !is_name {
        return refuse(StatusCode::BAD_REQUEST, "Таких имён в Инстаграме не бывает");
    }
    let accounts = server.store.accounts()?;
    let Some(account) = accounts.iter().find(|a| a.username == username).or(accounts.first()) else {
        return refuse(StatusCode::CONFLICT, "Нужен вход в Инстаграм");
    };
    match server.meta.discover(account, &username).await {
        Ok(found) => Ok(Json(found)),
        Err(error) => refuse(StatusCode::BAD_GATEWAY, &error.text()),
    }
}

async fn file(
    State(server): Shared,
    Part((folder, name)): Part<(String, String)>,
) -> Result<Response, Failure> {
    let kind = match name.rsplit_once('.') {
        Some((n, "jpg")) if is_plain(n) => "image/jpeg",
        Some((n, "mp4")) if is_plain(n) => "video/mp4",
        _ => return refuse(StatusCode::NOT_FOUND, "Нет такого файла"),
    };
    if !is_plain(&folder) {
        return refuse(StatusCode::NOT_FOUND, "Нет такого файла");
    }
    match tokio::fs::read(server.media.join(folder).join(name)).await {
        Ok(bytes) => Ok(([(header::CONTENT_TYPE, kind)], bytes).into_response()),
        Err(_) => refuse(StatusCode::NOT_FOUND, "Нет такого файла"),
    }
}
