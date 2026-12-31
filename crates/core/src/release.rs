use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Local, TimeZone};
use reqwest::multipart::{Form, Part};
use reqwest::{Client as Http, Method, RequestBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::AbortHandle;

use crate::login::Callback;
use crate::model::{Account, Chat, CommentStatus, Kit, Status, Trouble};
use crate::settings::cloud;
use crate::store::Store;
use crate::{RUNTIME, keys, texts};

#[derive(Clone)]
pub struct Server {
    http: Http,
    url: String,
    key: String,
    /// Общий сервер: файлы принимает частями, а вход возвращает на этот компьютер.
    is_cloud: bool,
}

pub fn key_name(url: &str) -> String {
    format!("server:{url}")
}

pub struct Login {
    pub url: String,
    way: Way,
}

enum Way {
    /// Свой сервер: ответ приходит ему, а мы спрашиваем.
    Ask(String),
    Here(Callback),
}

#[derive(Debug, Deserialize)]
struct Remote {
    id: String,
    rev: String,
    status: String,
    link: String,
    comment_status: String,
    error: String,
    reason: String,
    due_at: i64,
}

impl Server {
    pub fn of(url: Option<&str>) -> Result<Self> {
        let url = url.context("Не указан сервер публикации")?;
        let key = keys::read(&key_name(url))?.context("Нет ключа сервера публикации")?;
        Ok(Self::new(url, &key))
    }

    pub fn new(url: &str, key: &str) -> Self {
        let http = Http::builder()
            .connect_timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        let is_cloud = cloud().is_some_and(|cloud| cloud == url);
        Self { http, url: url.into(), key: key.into(), is_cloud }
    }

    /// Личный ключ на общем сервере заводится сам. `waits` — сколько постов там уже ждёт под прежним ключом.
    pub async fn join(url: &str, waits: usize) -> Result<()> {
        // Два входа подряд завели бы два ключа, и второй затёр бы первый.
        static JOINING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _joining = JOINING.lock().await;
        let name = key_name(url);
        if let Some(key) = keys::read(&name)? {
            match Self::new(url, &key).accounts().await {
                Err(error) if error.to_string() == NOT_KNOWN => {}
                answer => return answer.map(|_| ()),
            }
        } else if waits > 0 {
            // Под новым ключом старых постов не видно: поставленные заново вышли бы дважды.
            bail!(
                "Ключ сервера пропал из хранилища паролей, а в расписании ждут посты: {waits}. Верните ключ или уберите их из плана"
            );
        }
        let server = Self::new(url, "");
        let made = server.quick(server.http.post(format!("{url}/users"))).await?;
        let key = made["key"].as_str().and_then(keys::clean).context("Сервер публикации не прислал ключ")?;
        keys::save(&name, &key)
    }

    /// Стирает на общем сервере всё, что он знает об этом человеке.
    pub async fn leave(&self) -> Result<()> {
        match self.quick(self.request(Method::DELETE, "users/me")).await {
            Err(error) if error.to_string() != NOT_KNOWN => return Err(error),
            _ => {}
        }
        keys::delete(&key_name(&self.url))
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, format!("{}/{path}", self.url)).bearer_auth(&self.key)
    }

    async fn send(&self, request: RequestBuilder, limit: Duration) -> Result<Value> {
        let response =
            request.timeout(limit).send().await.map_err(|_| anyhow!("Нет связи с сервером публикации"))?;
        let is_ok = response.status().is_success();
        let status = response.status().as_u16();
        let answer: Value = response.json().await.unwrap_or_default();
        if is_ok {
            return Ok(answer);
        }
        match answer["error"].as_str() {
            Some(error) => bail!("{error}"),
            None => bail!("Сервер публикации ответил ошибкой {status}"),
        }
    }

    async fn quick(&self, request: RequestBuilder) -> Result<Value> {
        self.send(request, Duration::from_secs(40)).await
    }

    pub async fn accounts(&self) -> Result<Vec<Account>> {
        Ok(serde_json::from_value(self.quick(self.request(Method::GET, "accounts")).await?)?)
    }

    pub async fn start_login(&self, can_publish: bool) -> Result<Login> {
        let mut asked = json!({ "can_publish": can_publish });
        let callback = if self.is_cloud { Some(Callback::listen(true).await?) } else { None };
        if let Some(callback) = &callback {
            asked["port"] = callback.port.into();
            asked["state"] = callback.state.clone().into();
            asked["challenge"] = callback.challenge().into();
        }
        let answer = self.quick(self.request(Method::POST, "login").json(&asked)).await?;
        let word = |name: &str| answer[name].as_str().map(str::to_owned).context("Сервер ответил непонятно");
        Ok(Login {
            url: word("url")?,
            way: match callback {
                Some(callback) => Way::Here(callback),
                None => Way::Ask(word("state")?),
            },
        })
    }

    /// Ждёт, пока человек войдёт в браузере.
    pub async fn wait_login(&self, login: Login) -> Result<Vec<Account>> {
        let state = match login.way {
            Way::Ask(state) => state,
            Way::Here(callback) => return self.finish_login(callback).await,
        };
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let Ok(answer) = self.quick(self.request(Method::GET, &format!("login/{state}"))).await else {
                continue;
            };
            if let Some(error) = answer["error"].as_str().filter(|error| !error.is_empty()) {
                bail!("{error}");
            }
            let accounts: Vec<Account> = serde_json::from_value(answer["accounts"].clone())?;
            if !accounts.is_empty() {
                return Ok(accounts);
            }
        }
        bail!("Вход не закончен. Начните ещё раз")
    }

    async fn finish_login(&self, callback: Callback) -> Result<Vec<Account>> {
        let code = callback.code().await?.map_err(|why| match why.as_str() {
            "cancelled" => anyhow!("Вход отменён"),
            "no_account" => anyhow!("Нет профессионального аккаунта, которым можно управлять"),
            _ => anyhow!("Инстаграм не пустил. Попробуйте ещё раз"),
        })?;
        let asked = json!({ "code": code, "verifier": callback.verifier });
        let answer = self.quick(self.request(Method::POST, "login/finish").json(&asked)).await?;
        let accounts: Vec<Account> = serde_json::from_value(answer)?;
        if accounts.is_empty() {
            bail!("Нет профессионального аккаунта, которым можно управлять");
        }
        Ok(accounts)
    }

    pub async fn insta(&self, username: &str) -> Result<Value> {
        self.quick(self.request(Method::GET, &format!("insta/{username}"))).await
    }

    async fn put(&self, id: &str, mut kit: Value, files: Vec<(String, Vec<u8>)>) -> Result<()> {
        if self.is_cloud {
            let mut ids = Vec::new();
            for (name, bytes) in files {
                ids.push(self.upload(if name.ends_with(".mp4") { "mp4" } else { "jpg" }, bytes).await?);
            }
            kit["files"] = ids.into();
            return self
                .quick(self.request(Method::PUT, &format!("posts/{id}")).json(&kit))
                .await
                .map(|_| ());
        }
        let mut form = Form::new().text("kit", kit.to_string());
        for (name, bytes) in files {
            let kind = if name.ends_with(".mp4") { "video/mp4" } else { "image/jpeg" };
            form = form.part("file", Part::bytes(bytes).file_name(name).mime_str(kind)?);
        }
        let request = self.request(Method::PUT, &format!("posts/{id}")).multipart(form);
        self.send(request, Duration::from_secs(1800)).await.map(|_| ())
    }

    /// Файл уходит частями: за один запрос Cloudflare принимает не больше 100 МБ.
    async fn upload(&self, kind: &str, bytes: Vec<u8>) -> Result<String> {
        let asked = json!({ "kind": kind, "size": bytes.len() });
        let made = self.quick(self.request(Method::POST, "uploads").json(&asked)).await?;
        let id = made["id"].as_str().filter(|id| id.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        let part = made["part"].as_u64().filter(|part| *part > 0);
        let (Some(id), Some(part)) = (id, part) else {
            bail!("Сервер ответил непонятно")
        };
        for (i, piece) in bytes.chunks(part as usize).enumerate() {
            let path = format!("uploads/{id}/{}", i + 1);
            let mut tries = 0;
            loop {
                let request = self.request(Method::PUT, &path).body(piece.to_vec());
                match self.send(request, Duration::from_secs(300)).await {
                    // Повтор части ничего не портит: она ложится на то же место.
                    Err(error) if tries < 2 => {
                        tracing::debug!(%error, "часть файла не дошла");
                        tries += 1;
                        tokio::time::sleep(Duration::from_secs(tries * 2)).await;
                    }
                    sent => {
                        sent?;
                        break;
                    }
                }
            }
        }
        self.send(self.request(Method::POST, &format!("uploads/{id}")), Duration::from_secs(120)).await?;
        Ok(id.to_owned())
    }

    async fn posts(&self, chats: &[Chat]) -> Result<Vec<Remote>> {
        if !self.is_cloud {
            return Ok(serde_json::from_value(self.quick(self.request(Method::GET, "posts")).await?)?);
        }
        let ids: Vec<&str> =
            chats.iter().filter(|chat| is_open(chat)).map(|chat| chat.post_id.as_str()).collect();
        let mut posts = Vec::new();
        for ids in ids.chunks(100) {
            let request = self.request(Method::GET, "posts").query(&[("ids", ids.join(","))]);
            posts.extend(serde_json::from_value::<Vec<Remote>>(self.quick(request).await?)?);
        }
        Ok(posts)
    }
}

/// Слова сервера: по ним карточка предлагает войти.
pub const CHECKING: &str = "Проверяю, успел ли сервер принять пост";
/// Ключ на общем сервере стёрт, вместе с ним стёрты и посты.
pub const NOT_KNOWN: &str = "Сервер не узнал это приложение. Подключите публикацию заново в настройках";
pub const NO_ACCOUNT: &str = "Аккаунт не подключён для публикации";

/// Отправка на сервер публикации и сверка с ним.
pub struct Releases {
    store: Arc<Store>,
    /// Пусто, пока поток отправки ещё не запущен.
    sending: Mutex<HashMap<i64, Option<AbortHandle>>>,
    canceled: Mutex<HashMap<i64, Instant>>,
}

impl Releases {
    pub fn new(store: Arc<Store>) -> Arc<Self> {
        Arc::new(Self { store, sending: Mutex::default(), canceled: Mutex::default() })
    }

    fn sending(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Option<AbortHandle>>> {
        self.sending.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn canceled(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Instant>> {
        self.canceled.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn is_sending(&self, chat_id: i64) -> bool {
        self.sending().contains_key(&chat_id)
    }

    /// Кнопка в карточке: фиксирует файл, подпись, комментарий, аккаунт и время разом.
    pub fn approve(self: &Arc<Self>, server: Result<Server>, publishes: bool, chat_id: i64) {
        if self.is_sending(chat_id) {
            return;
        }
        self.sending().insert(chat_id, None);
        self.canceled().remove(&chat_id);
        if let Ok(Some(n)) = self.store.chat(chat_id).map(|chat| chat.version) {
            let _ = self.store.keep_forever(chat_id, n);
        }
        let releases = self.clone();
        self.store.touch();
        let task = RUNTIME.spawn(async move {
            let sent = releases.submit(&server, publishes, chat_id).await;
            releases.sending().remove(&chat_id);
            let _ = releases.store.edit_chat(chat_id, |chat| match sent {
                Ok(kit) => {
                    chat.post_id = kit.post_id.clone();
                    chat.kit = Some(kit);
                    chat.sent = None;
                    chat.status = Status::Scheduled;
                    chat.is_released = true;
                    chat.release_error = None;
                    chat.trouble = is_due(chat).then(due);
                }
                Err(error) => chat.release_error = Some(error.to_string()),
            });
        });
        if let Some(handle) = self.sending().get_mut(&chat_id) {
            *handle = Some(task.abort_handle());
        }
    }

    /// Комплект мог успеть дойти: просим сервер убрать его, а итог скажет только сверка.
    pub fn cancel(self: &Arc<Self>, server: Result<Server>, chat_id: i64) {
        if let Some(Some(task)) = self.sending().remove(&chat_id) {
            task.abort();
        }
        self.canceled().insert(chat_id, Instant::now());
        let _ = self.store.edit_chat(chat_id, |chat| chat.release_error = Some(CHECKING.into()));
        let (Ok(server), Ok(chat)) = (server, self.store.chat(chat_id)) else { return };
        // У замены на сервере стоит прежний комплект, его отмена не касается.
        if chat.kit.is_some_and(|kit| !kit.is_manual) || chat.post_id.is_empty() {
            return;
        }
        // Пока сервер убирает пост, новая отправка ждёт: иначе он убрал бы и её.
        self.sending().insert(chat_id, None);
        let releases = self.clone();
        RUNTIME.spawn(async move {
            let _ = server.quick(server.request(Method::DELETE, &format!("posts/{}", chat.post_id))).await;
            releases.sending().remove(&chat_id);
            releases.store.touch();
        });
    }

    async fn submit(&self, server: &Result<Server>, publishes: bool, chat_id: i64) -> Result<Kit> {
        let chat = self.store.chat(chat_id)?;
        let client = self.store.client(chat.client_id)?;
        let is_manual = is_manual(&chat, publishes);
        let account = match client.account {
            Some(account) => account,
            None if is_manual => Account::default(),
            None => bail!("Сначала войдите в Инстаграм"),
        };
        let n = chat.version.context("Поста ещё нет")?;
        let version = self.store.version(chat_id, n)?;
        let has_caption = version.scene.format.has_caption();
        let at = chat.release_at.context("Выберите время")?;
        // Срок ручного поста уже наступил, а подпись ещё правят: время остаётся прежним.
        let is_kept = is_manual && chat.kit.as_ref().is_some_and(|kit| kit.at == at);
        if at < Local::now().timestamp() - 3600 && !is_kept {
            bail!("Это время уже прошло, выберите другое");
        }
        let caption = if has_caption { chat.caption.trim().to_owned() } else { String::new() };
        let comment = if has_caption { chat.comment.trim().to_owned() } else { String::new() };
        if let Some(limit) = texts::limits(&caption).first() {
            bail!("Инстаграм не примет: {limit}");
        }
        let mut kit = Kit {
            post_id: if chat.post_id.is_empty() { new_id(chat_id) } else { chat.post_id },
            rev: String::new(),
            version: n,
            build: version.key,
            caption,
            comment,
            account,
            at,
            is_manual,
        };
        if is_manual {
            return Ok(kit);
        }
        kit.rev = match chat.sent {
            Some(sent) if (Kit { rev: String::new(), ..sent.clone() }) == kit => sent.rev,
            _ => new_id(chat_id),
        };
        self.store.edit_chat(chat_id, |chat| {
            chat.post_id = kit.post_id.clone();
            chat.sent = Some(kit.clone());
        })?;
        self.put_kit(need(server)?, chat_id, &kit).await?;
        Ok(kit)
    }

    async fn put_kit(&self, server: &Server, chat_id: i64, kit: &Kit) -> Result<()> {
        // Папки постов могли поменять местами: наружу ушла бы чужая картинка.
        self.store.relink(self.store.chat(chat_id)?.client_id)?;
        let dir = self.store.version_dir(chat_id, kit.version);
        let version = self.store.version(chat_id, kit.version)?;
        if !kit.is_of(&version) {
            bail!("Версия {} уже другая, проверьте пост и поставьте его заново", kit.version);
        }
        let scene = version.scene;
        let mut files = Vec::new();
        for name in scene.files() {
            let bytes = tokio::fs::read(dir.join(&name)).await.with_context(|| {
                format!("У версии {} пропал файл {name}, соберите её заново", kit.version)
            })?;
            files.push((name, bytes));
        }
        let asked = json!({
            "rev": kit.rev,
            "account": kit.account.id,
            "kind": scene.format,
            "caption": kit.caption,
            "comment": kit.comment,
            "due_at": kit.at,
        });
        server.put(&kit.post_id, asked, files).await
    }

    /// «Вернуть» после «убери из расписания»: тот же комплект, даже если чат уже правили.
    pub async fn restore(&self, server: &Result<Server>, chat_id: i64, kit: Kit) -> Result<()> {
        let chat = self.store.chat(chat_id)?;
        if chat.kit.is_some() || chat.sent.is_some() {
            bail!("«{}» уже снова в расписании", chat.title);
        }
        if !kit.is_manual {
            let server = need(server)?;
            // Ответ может потеряться: тогда пост найдёт сверка.
            self.store.edit_chat(chat_id, |chat| chat.sent = Some(kit.clone()))?;
            self.sending().insert(chat_id, None);
            let sent = self.put_kit(server, chat_id, &kit).await;
            self.sending().remove(&chat_id);
            self.store.touch();
            sent?;
        }
        self.store.edit_chat(chat_id, |chat| {
            chat.status = Status::Scheduled;
            chat.release_at = Some(kit.at);
            chat.kit = Some(kit);
            chat.sent = None;
        })
    }

    pub async fn reschedule(&self, server: &Result<Server>, chat_id: i64, at: i64) -> Result<()> {
        let chat = self.store.chat(chat_id)?;
        if chat.sent.is_some() {
            bail!("Сервер ещё не ответил, принял ли он «{}». Повторите через минуту", chat.title);
        }
        let kit = chat.kit.context("поста нет в расписании")?;
        if !kit.is_manual {
            let server = need(server)?;
            let request = server
                .request(Method::PATCH, &format!("posts/{}", kit.post_id))
                .json(&json!({ "due_at": at }));
            server.quick(request).await?;
        }
        self.store.edit_chat(chat_id, |chat| {
            chat.release_at = Some(at);
            chat.status = Status::Scheduled;
            chat.trouble = None;
            if let Some(kit) = &mut chat.kit {
                kit.at = at;
            }
        })
    }

    pub async fn unschedule(&self, server: &Result<Server>, chat_id: i64) -> Result<()> {
        let chat = self.store.chat(chat_id)?;
        let kit = chat.kit.as_ref().context("поста нет в расписании")?;
        if on_server(&chat) {
            let server = need(server)?;
            server.quick(server.request(Method::DELETE, &format!("posts/{}", kit.post_id))).await?;
        }
        self.forget(chat_id)
    }

    /// Убирает пост только у нас: на молчащем сервере он может остаться и выйти.
    pub fn forget(&self, chat_id: i64) -> Result<()> {
        self.store.edit_chat(chat_id, |chat| {
            chat.status = Status::Draft;
            chat.kit = None;
            chat.sent = None;
            chat.release_error = None;
            chat.trouble = None;
        })
    }

    pub fn due(&self) -> Result<Vec<Chat>> {
        let chats: Vec<Chat> =
            self.store.chats()?.into_iter().filter(|chat| chat.trouble.is_none() && is_due(chat)).collect();
        for chat in &chats {
            self.store.edit_chat(chat.id, |chat| chat.trouble = Some(due()))?;
        }
        Ok(chats)
    }

    pub fn done(&self, chat_id: i64) -> Result<()> {
        self.store.edit_chat(chat_id, |chat| {
            chat.status = Status::Published;
            chat.trouble = None;
        })
    }

    /// Человек увидел пост в Инстаграме сам.
    pub async fn is_out(&self, server: &Result<Server>, chat_id: i64) -> Result<()> {
        let server = need(server)?;
        let id = self.store.chat(chat_id)?.post_id;
        server.quick(server.request(Method::POST, &format!("posts/{id}/out"))).await?;
        self.done(chat_id)
    }

    /// `again` — человек решил выложить пост, про который неизвестно, вышел ли он.
    pub async fn retry(&self, server: &Result<Server>, chat_id: i64, again: bool) -> Result<()> {
        let server = need(server)?;
        let chat = self.store.chat(chat_id)?;
        let mut kit = chat.kit.context("поста нет в расписании")?;
        if chat.trouble.is_some_and(|trouble| trouble.is_lost) {
            kit.at = kit.at.max(Local::now().timestamp());
            if let Err(error) = self.put_kit(server, chat_id, &kit).await {
                if error.to_string() == NO_ACCOUNT {
                    self.store.edit_chat(chat_id, |chat| {
                        if let Some(trouble) = &mut chat.trouble {
                            trouble.needs_login = true;
                        }
                    })?;
                }
                return Err(error);
            }
        } else {
            let request = server.request(Method::POST, &format!("posts/{}/retry", kit.post_id));
            // Пока сервер не ответил, сверка не вернёт прошлый сбой на экран.
            self.sending().insert(chat_id, None);
            let asked = server.quick(request.json(&json!({ "again": again }))).await;
            self.sending().remove(&chat_id);
            self.store.touch();
            asked?;
            if chat.status != Status::Published {
                kit.at = Local::now().timestamp();
            }
        }
        self.store.edit_chat(chat_id, |chat| {
            chat.trouble = None;
            chat.release_at = Some(kit.at);
            chat.kit = Some(kit);
            if chat.status == Status::Failed {
                chat.status = Status::Scheduled;
            } else if chat.comment_status == CommentStatus::Failed {
                chat.comment_status = CommentStatus::Waiting;
            }
        })
    }

    /// Возвращает чаты, в которых только что случился сбой: о них приходит уведомление.
    pub async fn sync(&self, server: &Server) -> Result<Vec<Chat>> {
        // Чаты читаются раньше ответа сервера: пост, поставленный между ними, не покажется пропавшим.
        let chats = self.store.chats()?;
        let remote = server.posts(&chats).await?;
        let mut broken = Vec::new();
        for chat in
            chats.into_iter().filter(|chat| if server.is_cloud { is_open(chat) } else { on_server(chat) })
        {
            let post = remote.iter().find(|post| post.id == chat.post_id);
            // Отменённая отправка ещё может дойти, минуту ждём её.
            let is_fresh =
                self.canceled().get(&chat.id).is_some_and(|since| since.elapsed() < Duration::from_secs(60));
            let settle = |chat: &mut Chat| {
                let is_canceled = chat.release_error.as_deref() == Some(CHECKING);
                let rev = chat.sent.as_ref().map(|sent| sent.rev.clone());
                match post {
                    Some(post) => apply(chat, post),
                    None if is_fresh => return,
                    None => lose(chat),
                }
                if !is_canceled || chat.sent.is_some() && is_fresh {
                    return;
                }
                chat.sent = None;
                chat.release_error = Some(match post {
                    Some(post) if Some(&post.rev) == rev.as_ref() => {
                        "Сервер успел принять пост. Убрать его можно в расписании".into()
                    }
                    _ => "Отправка остановлена".into(),
                });
            };
            let mut new = chat.clone();
            settle(&mut new);
            let now = self.store.chat(chat.id)?;
            if new == chat || self.is_sending(chat.id) || now.kit != chat.kit || now.sent != chat.sent {
                continue;
            }
            self.store.edit_chat(chat.id, settle)?;
            if new.trouble.is_some() && chat.trouble != new.trouble {
                broken.push(new);
            }
        }
        Ok(broken)
    }

    /// Сервер не отвечает: о постах, чей срок уже прошёл, честно говорим, что ничего не знаем.
    pub fn lost_touch(&self) -> Result<()> {
        let is_overdue = |chat: &Chat| {
            chat.status == Status::Scheduled
                && chat.trouble.is_none()
                && chat
                    .kit
                    .as_ref()
                    .is_some_and(|kit| !kit.is_manual && kit.at < Local::now().timestamp() - 600)
        };
        for chat in self.store.chats()?.into_iter().filter(is_overdue) {
            self.store.edit_chat(chat.id, |chat| {
                chat.trouble = Some(Trouble {
                    text: "Сервер публикации не отвечает, вышел ли пост, неизвестно".into(),
                    is_silent: true,
                    ..Trouble::default()
                });
            })?;
        }
        Ok(())
    }
}

fn is_due(chat: &Chat) -> bool {
    chat.status == Status::Scheduled
        && chat.kit.as_ref().is_some_and(|kit| kit.is_manual && kit.at <= Local::now().timestamp())
}

fn due() -> Trouble {
    Trouble { text: "Пора выложить".into(), is_due: true, ..Trouble::default() }
}

fn need(server: &Result<Server>) -> Result<&Server> {
    server.as_ref().map_err(|error| anyhow!("{error}"))
}

/// Пост, который уже на сервере или мог туда попасть, меняется там же, даже если публикацию выключили.
pub fn is_manual(chat: &Chat, publishes: bool) -> bool {
    !publishes && !on_server(chat)
}

pub fn on_server(chat: &Chat) -> bool {
    chat.sent.is_some() || chat.kit.as_ref().is_some_and(|kit| !kit.is_manual)
}

/// Сервер ещё может сказать о посте новое.
pub fn is_open(chat: &Chat) -> bool {
    on_server(chat)
        && (chat.sent.is_some()
            || chat.status != Status::Published
            || matches!(chat.comment_status, CommentStatus::Waiting | CommentStatus::Failed))
}

/// Выйдет с сервера сам, уже мог туда попасть или уже мог выйти: на другом сервере он вышел бы второй раз.
pub fn waits_on_server(chat: &Chat) -> bool {
    let is_unknown = chat.trouble.as_ref().is_some_and(|trouble| trouble.is_unknown);
    on_server(chat) && (chat.sent.is_some() || chat.status == Status::Scheduled || is_unknown)
}

fn lose(chat: &mut Chat) {
    // Отправка не дошла: на сервере её нет, черновик остаётся черновиком.
    chat.sent = None;
    if !on_server(chat)
        || chat.status == Status::Published
        || chat.trouble.as_ref().is_some_and(|t| t.is_lost)
    {
        return;
    }
    chat.status = Status::Failed;
    chat.trouble = Some(Trouble {
        text: "Сервер публикации не знает об этом посте".into(),
        is_lost: true,
        ..Trouble::default()
    });
}

fn apply(chat: &mut Chat, post: &Remote) {
    // Ответ на отправку потерялся, но сервер её принял.
    if let Some(sent) = &chat.sent {
        if sent.rev == post.rev {
            chat.kit = chat.sent.take();
            chat.release_error = None;
        } else if matches!(post.status.as_str(), "published" | "unknown") {
            let sent = chat.sent.take();
            chat.kit = chat.kit.take().or(sent);
            chat.release_error = (post.status == "published")
                .then(|| "Вышла прежняя версия: сервер начал выпускать её раньше замены".into());
        } else if chat.kit.is_none() {
            chat.release_error = Some("На сервере осталась прошлая отправка этого поста. Повторите".into());
            return;
        }
    }
    chat.status = match post.status.as_str() {
        "published" => Status::Published,
        "failed" | "unknown" => Status::Failed,
        _ => Status::Scheduled,
    };
    chat.comment_status = match post.comment_status.as_str() {
        "waiting" => CommentStatus::Waiting,
        "done" => CommentStatus::Done,
        "failed" => CommentStatus::Failed,
        _ => CommentStatus::None,
    };
    chat.link = post.link.clone();
    if let Some(kit) = &mut chat.kit {
        if chat.release_at == Some(kit.at) {
            chat.release_at = Some(post.due_at);
        }
        kit.at = post.due_at;
    }
    let is_unknown = post.status == "unknown";
    let is_broken = is_unknown || post.status == "failed" || post.comment_status == "failed";
    chat.trouble = is_broken.then(|| Trouble {
        text: post.error.clone(),
        needs_login: post.reason == "login",
        is_late: post.reason == "late",
        is_unknown,
        ..Trouble::default()
    });
}

pub(crate) fn new_id(chat_id: i64) -> String {
    format!("{chat_id}-{:x}", Local::now().timestamp_nanos_opt().unwrap_or_default())
}

pub fn local(at: i64) -> DateTime<Local> {
    Local.timestamp_opt(at, 0).earliest().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn another_build_under_the_approved_number_is_not_published() {
        let root = std::env::temp_dir().join(format!("lasysmm-swap-{}", std::process::id()));
        let store = Arc::new(Store::open(root.clone()).unwrap());
        let client = store.add_client("Петля").unwrap().id;
        let chat = store.add_chat(client, crate::model::ChatKind::Post, "Шарф").unwrap();
        let build = store.new_build(chat);
        std::fs::create_dir_all(&build).unwrap();
        let n = store.add_version(chat, Default::default(), &build).unwrap();
        let releases = Releases::new(store.clone());
        let server = Server::new("http://127.0.0.1:1", "k");
        let kit = Kit { version: n, build: "чужая".into(), ..Kit::default() };
        let error = releases.put_kit(&server, chat, &kit).await.unwrap_err();
        assert!(error.to_string().contains("уже другая"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_post_that_may_be_out_does_not_go_to_another_server() {
        let trouble = Trouble { is_unknown: true, ..Trouble::default() };
        let kit = Some(Kit::default());
        let mut chat = Chat { kit, status: Status::Failed, trouble: Some(trouble), ..Chat::default() };
        assert!(waits_on_server(&chat) && Store::may_delete(std::slice::from_ref(&chat)).is_err());
        chat.trouble = Some(Trouble::default());
        assert!(!waits_on_server(&chat) && Store::may_delete(&[chat]).is_ok());
    }

    #[test]
    fn a_post_accepted_before_the_answer_was_lost_is_found_again() {
        let sent = Kit { post_id: "1-a".into(), rev: "b".into(), ..Kit::default() };
        let lost = Chat { post_id: "1-a".into(), sent: Some(sent.clone()), ..Chat::default() };
        let remote = |rev: &str| Remote {
            id: "1-a".into(),
            rev: rev.into(),
            status: "scheduled".into(),
            link: String::new(),
            comment_status: "none".into(),
            error: String::new(),
            reason: String::new(),
            due_at: 0,
        };

        let mut chat = lost.clone();
        apply(&mut chat, &remote("b"));
        assert_eq!((chat.status, chat.kit.as_ref()), (Status::Scheduled, Some(&sent)));
        assert!(!is_manual(&lost, false), "пост мог дойти до сервера: руками вышел бы второй");

        let mut chat = lost;
        apply(&mut chat, &remote("a"));
        assert_eq!((chat.status, chat.kit), (Status::Draft, None));

        let old = Kit { rev: "a".into(), version: 1, ..sent.clone() };
        let sent = Some(Kit { version: 2, ..sent });
        let mut chat = Chat { post_id: "1-a".into(), kit: Some(old.clone()), sent, ..Chat::default() };
        apply(&mut chat, &Remote { status: "published".into(), ..remote("a") });
        assert_eq!((chat.status, chat.kit), (Status::Published, Some(old)));
    }
}
