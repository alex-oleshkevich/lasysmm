use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::documents;
use crate::library;
use crate::memory::State;
use crate::model::{Chat, ChatKind, Client, Draft, Fix, Format, Layer, Message, Scene, Status, Version};
use crate::reel::{THUMBS_PER_SECOND, max_ms};
use crate::release::new_id;
use crate::render::MAX_SLIDES;
use crate::search::MAX_PICTURES;
use crate::spend::Entry;

const NEW: &str = "new-";
/// Превью, черновые сборки и служебные копии чатов. Агент туда не смотрит.
const OWN: &str = ".lasysmm";
const NOTES: &str = "library.json";
const MAX_NOTE: usize = 160;
const MAX_NOTES_BYTES: u64 = 8 << 20;
const FILES: &str = "files";
const POSTS: &str = "posts";
const CHAT: &str = "chat.json";
const REFERENCES: &str = "references";
const VERSION: &str = "version.json";
const ABOUT: &str = "about.md";
// ponytail: предел обхода папки, дальше нужен индекс
const MAX_FILES: usize = 5000;
const MAX_TITLE: usize = 60;
const MAX_JSON_BYTES: u64 = 64 << 20;
const MAX_TEXT_BYTES: u64 = 4 << 20;
const COLORS: [u32; 6] = [0x2f5d8a, 0xa5561a, 0x7a4a9e, 0x1c7467, 0x9a3b5c, 0x5b6b1f];

pub struct Store {
    /// Держится, пока приложение открыто: вторая копия испортила бы работу первой.
    _lock: fs::File,
    root: PathBuf,
    db: Mutex<Connection>,
    about: Mutex<()>,
    shared: Mutex<()>,
    changed: watch::Sender<u64>,
    /// Название папки поста занимают по одному, и описания файлов пишут тоже.
    claiming: Mutex<()>,
}

impl Store {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root).with_context(|| format!("папка {}", root.display()))?;
        let lock = fs::File::create(root.join(".lock"))?;
        if lock.try_lock().is_err() {
            bail!("Приложение уже открыто");
        }
        let db = Connection::open(root.join("lasysmm.db"))?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS client (id INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS chat (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 client_id INTEGER NOT NULL REFERENCES client(id),
                 data TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS version (
                 chat_id INTEGER NOT NULL REFERENCES chat(id),
                 n INTEGER NOT NULL,
                 data TEXT NOT NULL,
                 PRIMARY KEY (chat_id, n)
             );
             CREATE TABLE IF NOT EXISTS memory (key TEXT PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS spend (ref TEXT PRIMARY KEY, data TEXT NOT NULL);",
        )?;
        let store = Self {
            _lock: lock,
            root,
            db: Mutex::new(db),
            about: Mutex::default(),
            shared: Mutex::default(),
            changed: watch::Sender::new(0),
            claiming: Mutex::default(),
        };
        store.move_into_folders()?;
        for client in store.clients()? {
            store.move_into_posts(client.id)?;
        }
        store.mark_interrupted()?;
        store.sweep();
        Ok(store)
    }

    pub fn default_root() -> PathBuf {
        if let Some(root) = std::env::var_os("LASYSMM_DATA") {
            return root.into();
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        if cfg!(target_os = "macos") {
            return home.join("Library/Application Support/lasysmm");
        }
        std::env::var_os("XDG_DATA_HOME")
            .map_or_else(|| home.join(".local/share"), PathBuf::from)
            .join("lasysmm")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn touch(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn clients(&self) -> Result<Vec<Client>> {
        list(&self.db(), "SELECT id, data FROM client ORDER BY id", [])
            .map(|rows| rows.into_iter().map(|(id, client)| Client { id, ..client }).collect())
    }

    pub fn client(&self, id: i64) -> Result<Client> {
        self.clients()?.into_iter().find(|client| client.id == id).context("клиента нет")
    }

    pub fn add_client(&self, name: &str) -> Result<Client> {
        let mut client = Client { name: name.into(), color: self.next_color()?, ..Client::default() };
        {
            let mut db = self.db();
            let tx = db.transaction()?;
            client.id = insert_client(&tx, &client)?;
            client.folder = self.root.join("clients").join(client.id.to_string());
            fs::create_dir_all(client.folder.join(FILES))?;
            save_client(&tx, client.id, &client)?;
            tx.commit()?;
        }
        self.touch();
        Ok(client)
    }

    /// Папка с таким именем, которой ещё нет. Место унесённой папки клиента занято: иначе новый получил бы его чаты.
    pub fn free_folder(&self, inside: &Path, title: &str) -> PathBuf {
        let name = dir_name(title);
        let name = if name.is_empty() { "Новый клиент" } else { &name };
        let gone: Vec<_> =
            self.clients().unwrap_or_default().into_iter().map(|client| client.folder).collect();
        let is_gone = |name: &str| {
            gone.iter().any(|folder| folder.file_name().is_some_and(|own| own == name) && !folder.exists())
        };
        let free = |name: &String| inside.join(name).symlink_metadata().is_err() && !is_gone(name);
        let more = (2..).map(|i| format!("{name}-{i}"));
        let name = std::iter::once(name.to_owned()).chain(more).find(free).unwrap_or_default();
        inside.join(name)
    }

    /// Папка человека становится клиентом. Если с ней уже работали, чаты и версии возвращаются.
    pub fn open_folder(&self, folder: &Path) -> Result<i64> {
        let folder = folder.canonicalize().with_context(|| format!("папка {}", folder.display()))?;
        if let Some(client) = self.clients()?.into_iter().find(|client| client.folder == folder) {
            self.check_client_dir(client.id)?;
            self.move_into_posts(client.id)?;
            return Ok(client.id);
        }
        self.check_folder(&folder, None)?;
        if folder.join(ABOUT).exists() {
            fs::read_to_string(folder.join(ABOUT)).context("about.md в этой папке не прочитать")?;
        }
        let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let saved: Option<Client> = read_json(&folder.join(OWN).join("client.json"))?;
        let mut client = saved.unwrap_or(Client { name, color: self.next_color()?, ..Client::default() });
        client.folder = folder;
        // Папку могли прислать: чужой текст не должен ждать в поле сообщения.
        client.draft = Draft::default();
        let chats = client.folder.join(OWN).join("chats");
        fs::create_dir_all(&chats)?;
        if has_links(&client.folder.join(OWN))? {
            bail!("в служебной папке {OWN} есть ссылки, такую папку открывать опасно");
        }
        let mut saved: Vec<(Chat, Option<PathBuf>)> = Vec::new();
        for entry in fs::read_dir(&chats)? {
            let dir = entry?.path();
            let Some(chat) = read_json::<Chat>(&dir.join(CHAT))? else { continue };
            saved.push((chat, Some(dir)));
        }
        let posts = client.folder.join(POSTS);
        let found = posts_in(&posts);
        for (chat, _) in &mut saved {
            chat.folder = locate(&found, chat);
            if !found.iter().any(|(name, key)| *name == chat.folder && *key == chat.post_key) {
                chat.folder.clear();
            }
        }
        // Одна метка на два чата приходит только из испорченной копии: папка остаётся за первым.
        let mut keys = std::collections::HashSet::new();
        for (chat, _) in &mut saved {
            if !keys.insert(chat.post_key.clone()) {
                chat.folder.clear();
                chat.post_key.clear();
            }
        }
        // Проверка идёт раньше чтения и записи: по ссылке они ушли бы наружу.
        for name in saved.iter().map(|(chat, _)| &chat.folder).chain(found.iter().map(|(name, _)| name)) {
            if !name.is_empty() && has_links(&posts.join(name))? {
                bail!("в папке поста «{name}» есть ссылки, такую папку открывать опасно");
            }
        }
        for (name, key) in &found {
            if saved.iter().any(|(chat, _)| chat.folder == *name) {
                continue;
            }
            let post = posts.join(name);
            let Some(chat) = read_json::<Chat>(&post.join(CHAT))? else { continue };
            let mut own = key.clone();
            // Папку поста скопировали: у копии будет своя метка, иначе чаты спутают папки.
            if saved.iter().any(|(other, _)| other.post_key == *key) {
                // Метка выводится из прежней: после обрыва получится та же, и работа продолжится.
                while found.iter().any(|(_, key)| *key == own)
                    || saved.iter().any(|(other, _)| other.post_key == own)
                {
                    own = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{own}/{name}")));
                }
                for version in made_in(&post, key)? {
                    let mark = post.join(format!("v{}", version.n)).join(OWN);
                    write_whole(&mark, version_mark(&own, &version).as_bytes())?;
                }
                write_whole(&post.join(OWN), own.as_bytes())?;
            }
            saved.push((Chat { folder: name.clone(), post_key: own, ..chat }, None));
        }
        saved.sort_by_key(|(chat, _)| chat.id);
        let mut known: Vec<String> =
            self.chats()?.into_iter().map(|chat| chat.post_id).filter(|id| !id.is_empty()).collect();
        let mut tags: Vec<String> = self.chats()?.into_iter().map(|chat| chat.tag).collect();
        {
            let mut db = self.db();
            let tx = db.transaction()?;
            client.id = insert_client(&tx, &client)?;
            let mut moves = Vec::new();
            for (mut chat, dir) in saved {
                chat.client_id = client.id;
                interrupt(&mut chat);
                distrust(&mut chat, &known)?;
                // У копии чата расходы свои.
                if tags.contains(&chat.tag) {
                    chat.tag.clear();
                }
                tags.extend(Some(chat.tag.clone()).filter(|tag| !tag.is_empty()));
                known.extend(Some(chat.post_id.clone()).filter(|id| !id.is_empty()));
                chat.id = insert_chat(&tx, &chat)?;
                let mut versions = Vec::new();
                if !chat.folder.is_empty() {
                    versions = made_in(&posts.join(&chat.folder), &chat.post_key)?;
                }
                for mut version in dir.as_deref().map_or(Ok(Vec::new()), versions_in)? {
                    if versions.iter().all(|made| made.n != version.n) {
                        // Метка прерванного переезда в копии чата не подойдёт, а место у этих версий своё.
                        version.key.clear();
                        versions.push(version);
                    }
                }
                if !versions.iter().any(|version| Some(version.n) == chat.version) {
                    match versions.iter().max_by_key(|version| version.n) {
                        Some(last) => chat.open_version(last),
                        None => chat.version = None,
                    }
                }
                let approved = chat.kit.iter().chain(&chat.sent).map(|kit| kit.version);
                chat.last_version = approved.max().unwrap_or(0).max(chat.last_version);
                for version in versions {
                    tx.execute(
                        "INSERT OR IGNORE INTO version (chat_id, n, data) VALUES (?1, ?2, ?3)",
                        params![chat.id, version.n, serde_json::to_string(&version)?],
                    )?;
                }
                // Новый номер может совпасть с ещё не переехавшей папкой.
                let aside = chats.join(format!("moving-{}", chat.id));
                if let Some(dir) = &dir {
                    fs::rename(dir, &aside)?;
                }
                moves.push((dir.is_some().then_some(aside), chat));
            }
            for (aside, chat) in moves {
                if let Some(aside) = aside {
                    fs::rename(aside, chats.join(chat.id.to_string()))?;
                }
                save_chat(&tx, chat.id, &chat)?;
            }
            save_client(&tx, client.id, &client)?;
            tx.commit()?;
        }
        self.move_into_posts(client.id)?;
        self.touch();
        Ok(client.id)
    }

    /// Подойдёт ли папка новому клиенту. `true` — с ней уже работали.
    pub fn look_at_folder(&self, folder: &Path) -> Result<(PathBuf, bool)> {
        let folder = folder.canonicalize().with_context(|| format!("папка {}", folder.display()))?;
        let is_open = self.clients()?.iter().any(|client| client.folder == folder);
        if !is_open {
            self.check_folder(&folder, None)?;
        }
        let is_known = is_open || folder.join(OWN).exists();
        Ok((folder, is_known))
    }

    /// Человек перенёс папку клиента и показывает, где она теперь.
    pub fn move_folder(&self, id: i64, folder: &Path) -> Result<()> {
        let folder = folder.canonicalize().with_context(|| format!("папка {}", folder.display()))?;
        self.check_folder(&folder, Some(id))?;
        let client = self.client(id)?;
        let saved: Option<Client> = read_json(&folder.join(OWN).join("client.json"))?;
        if saved.is_none_or(|saved| saved.folder != client.folder) {
            bail!("это не папка клиента «{}»", client.name);
        }
        self.edit_client(id, |client| client.folder = folder)?;
        self.move_into_posts(id)
    }

    /// Папки клиентов не пересекаются: иначе агент одного увидит файлы другого.
    fn check_folder(&self, folder: &Path, own: Option<i64>) -> Result<()> {
        if !folder.is_dir() {
            bail!("это не папка");
        }
        if folder.ancestors().any(is_post) {
            bail!("это папка одного поста: выберите папку клиента, в которой лежит posts");
        }
        refuse_links(folder)?;
        let overlaps = |other: &Path| folder.starts_with(other) || other.starts_with(folder);
        if overlaps(&self.root.canonicalize()?) {
            bail!("эта папка слишком общая: выберите папку одного клиента");
        }
        let others = self.clients()?.into_iter().filter(|client| Some(client.id) != own);
        if let Some(other) = others.into_iter().find(|client| overlaps(&client.folder)) {
            bail!("эта папка пересекается с папкой клиента «{}»", other.name);
        }
        Ok(())
    }

    fn next_color(&self) -> Result<u32> {
        Ok(COLORS[self.clients()?.len() % COLORS.len()])
    }

    pub fn edit_client<T>(&self, id: i64, edit: impl FnOnce(&mut Client) -> T) -> Result<T> {
        let result = {
            let db = self.db();
            let mut client: Client =
                one(&db, "SELECT data FROM client WHERE id = ?1", [id])?.context("клиента нет")?;
            let result = edit(&mut client);
            save_client(&db, id, &client)?;
            result
        };
        self.touch();
        Ok(result)
    }

    pub fn chats(&self) -> Result<Vec<Chat>> {
        list(&self.db(), "SELECT id, data FROM chat ORDER BY id DESC", [])
            .map(|rows| rows.into_iter().map(|(id, chat)| Chat { id, ..chat }).collect())
    }

    pub fn chat(&self, id: i64) -> Result<Chat> {
        let chat: Chat = one(&self.db(), "SELECT data FROM chat WHERE id = ?1", [id])?.context("чата нет")?;
        Ok(Chat { id, ..chat })
    }

    pub fn add_chat(&self, client_id: i64, kind: ChatKind, title: &str) -> Result<i64> {
        let chat = Chat { client_id, kind, title: title.into(), ..Chat::default() };
        let id = {
            let db = self.db();
            let id = insert_chat(&db, &chat)?;
            save_chat(&db, id, &chat)?;
            id
        };
        self.touch();
        Ok(id)
    }

    pub fn about_chat(&self, client_id: i64) -> Result<i64> {
        let found = self
            .chats()?
            .into_iter()
            .find(|chat| chat.client_id == client_id && chat.kind == ChatKind::About);
        match found {
            Some(chat) => Ok(chat.id),
            None => self.add_chat(client_id, ChatKind::About, "О клиенте"),
        }
    }

    pub fn edit_chat<T>(&self, id: i64, edit: impl FnOnce(&mut Chat) -> T) -> Result<T> {
        let result = {
            let db = self.db();
            let mut chat: Chat =
                one(&db, "SELECT data FROM chat WHERE id = ?1", [id])?.context("чата нет")?;
            chat.id = id;
            let result = edit(&mut chat);
            save_chat(&db, id, &chat)?;
            result
        };
        self.touch();
        Ok(result)
    }

    pub fn say(&self, chat_id: i64, message: Message) -> Result<()> {
        self.edit_chat(chat_id, |chat| chat.messages.push(message))
    }

    /// Журнал платных запросов: удаление чата и клиента его не трогает.
    pub fn record_spend(&self, reference: &str, entry: &Entry) -> Result<()> {
        self.db().execute(
            "INSERT INTO spend (ref, data) VALUES (?1, ?2)
             ON CONFLICT (ref) DO UPDATE SET data = json_set(spend.data, '$.usd', excluded.data ->> '$.usd')
             WHERE excluded.data ->> '$.usd' IS NOT NULL",
            params![reference, serde_json::to_string(entry)?],
        )?;
        self.touch();
        Ok(())
    }

    /// Прежняя запись с тем же номером остаётся под другим: цена придёт уже новой.
    pub fn rename_spend(&self, reference: &str, new: &str) -> Result<()> {
        let db = self.db();
        db.execute("UPDATE spend SET ref = ref || ' ' || rowid WHERE ref = ?1", [new])?;
        db.execute("UPDATE spend SET ref = ?2 WHERE ref = ?1", params![reference, new])?;
        Ok(())
    }

    pub fn forget_spend(&self, reference: &str) -> Result<()> {
        self.db().execute("DELETE FROM spend WHERE ref = ?1", [reference])?;
        self.touch();
        Ok(())
    }

    pub fn spent(&self) -> Result<Vec<Entry>> {
        let rows = list(&self.db(), "SELECT rowid, data FROM spend ORDER BY rowid", [])?;
        Ok(rows.into_iter().map(|(_, entry)| entry).collect())
    }

    pub fn spent_on(&self, tag: &str) -> Result<Vec<Entry>> {
        let sql = "SELECT rowid, data FROM spend WHERE data ->> '$.tag' = ?1";
        let rows = list(&self.db(), sql, [tag])?;
        Ok(rows.into_iter().map(|(_, entry)| entry).collect())
    }

    /// Пост, который ещё может выйти, без ведома человека не пропадает.
    pub fn may_delete(chats: &[Chat]) -> Result<()> {
        if let Some(chat) = chats.iter().find(|chat| chat.status == Status::Scheduled) {
            bail!("сначала уберите «{}» из расписания", chat.title);
        }
        if let Some(chat) = chats.iter().find(|chat| chat.sent.is_some()) {
            bail!("сервер публикации ещё не ответил, принял ли он «{}»", chat.title);
        }
        let is_unknown = |chat: &&Chat| chat.trouble.as_ref().is_some_and(|trouble| trouble.is_unknown);
        if let Some(chat) = chats.iter().find(is_unknown) {
            bail!("сначала ответьте, вышел ли «{}»", chat.title);
        }
        Ok(())
    }

    /// В папку поста человек мог положить своё, поэтому из неё уходит только сделанное здесь.
    pub fn delete_chat(&self, id: i64) -> Result<()> {
        let client_id = self.chat(id)?.client_id;
        if self.client_dir(client_id).is_dir() {
            self.relink(client_id)?;
        }
        let (own, post, versions) = (self.chat_dir(id), self.post_dir(id), self.versions(id)?);
        let chat = self.chat(id)?;
        let olds: Vec<_> = versions.iter().map(|version| self.old_place(&chat, version)).collect();
        self.delete(std::slice::from_ref(&chat), None)?;
        for (old, version) in olds.iter().zip(&versions) {
            if let Some(old) = old {
                remove_made(old, version);
            }
        }
        clear_own(&own);
        let Some(post) = post else { return Ok(()) };
        for version in versions {
            let dir = post.join(format!("v{}", version.n));
            if is_version(&dir, &chat.post_key, &version) {
                remove_made(&dir, &version);
            }
        }
        let _ = fs::remove_file(post.join(CHAT));
        let _ = fs::remove_file(post.join(OWN));
        let _ = fs::remove_dir(post);
        Ok(())
    }

    /// Папку человека не трогаем: клиент уходит из приложения, файлы и чаты остаются в ней.
    pub fn delete_client(&self, id: i64) -> Result<()> {
        let client = self.client(id)?;
        let chats: Vec<Chat> = self.chats()?.into_iter().filter(|chat| chat.client_id == id).collect();
        self.delete(&chats, Some(id))?;
        if self.is_own_folder(&client) {
            let _ = fs::remove_dir_all(&client.folder);
        }
        Ok(())
    }

    fn delete(&self, chats: &[Chat], client: Option<i64>) -> Result<()> {
        Self::may_delete(chats)?;
        {
            let mut db = self.db();
            let tx = db.transaction()?;
            for chat in chats {
                tx.execute("DELETE FROM version WHERE chat_id = ?1", [chat.id])?;
                tx.execute("DELETE FROM chat WHERE id = ?1", [chat.id])?;
            }
            if let Some(client) = client {
                tx.execute("DELETE FROM client WHERE id = ?1", [client])?;
            }
            tx.commit()?;
        }
        self.touch();
        Ok(())
    }

    /// Папку завело само приложение, а не человек.
    pub fn is_own_folder(&self, client: &Client) -> bool {
        client.folder == self.root.join("clients").join(client.id.to_string())
    }

    pub fn versions(&self, chat_id: i64) -> Result<Vec<Version>> {
        let rows = list(&self.db(), "SELECT n, data FROM version WHERE chat_id = ?1 ORDER BY n", [chat_id])?;
        Ok(rows.into_iter().map(|(_, version)| version).collect())
    }

    pub fn version(&self, chat_id: i64, n: u32) -> Result<Version> {
        one(&self.db(), "SELECT data FROM version WHERE chat_id = ?1 AND n = ?2", params![chat_id, n])?
            .context("версии нет")
    }

    pub fn next_version(&self, chat_id: i64) -> Result<u32> {
        next_version(&self.db(), chat_id)
    }

    /// Каждая сборка идёт в своей папке: две сразу не затрут друг друга.
    pub fn new_build(&self, chat_id: i64) -> PathBuf {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        self.chat_dir(chat_id).join(format!("{NEW}{}-{n}", std::process::id()))
    }

    /// Номер и папку версия получает здесь, когда файлы готовы.
    pub fn add_version(&self, chat_id: i64, version: Version, build: &Path) -> Result<u32> {
        self.keep_texts(chat_id)?;
        let post = self.claim_post_dir(chat_id)?;
        let key = self.chat(chat_id)?.post_key;
        let n = {
            let db = self.db();
            let mut n = next_version(&db, chat_id)?;
            // Папку с таким именем мог завести человек.
            while post.join(format!("v{n}")).symlink_metadata().is_ok() {
                n += 1;
            }
            let dir = post.join(format!("v{n}"));
            let files: Vec<String> =
                fs::read_dir(build)?.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).collect();
            let stamps = files.iter().map(|name| stamp(&build.join(name))).collect();
            let mut version = Version { n, files, stamps, is_approved: false, ..version };
            sign(&key, &mut version, build)?;
            fs::rename(build, &dir)?;
            db.execute(
                "INSERT INTO version (chat_id, n, data) VALUES (?1, ?2, ?3)",
                params![chat_id, n, serde_json::to_string(&version)?],
            )?;
            n
        };
        self.edit_chat(chat_id, |chat| chat.version = Some(n))?;
        Ok(n)
    }

    /// Убирает версию, в папке которой только нетронутые файлы приложения. `false` — оставлена как есть.
    pub fn drop_version(&self, chat_id: i64, n: u32) -> Result<bool> {
        let version = self.version(chat_id, n)?;
        let dir = self.version_dir(chat_id, n);
        if version.is_approved || self.chat(chat_id)?.version == Some(n) || !is_untouched(&dir, &version) {
            return Ok(false);
        }
        self.db().execute("DELETE FROM version WHERE chat_id = ?1 AND n = ?2", params![chat_id, n])?;
        let _ = fs::remove_dir_all(dir);
        self.touch();
        Ok(true)
    }

    /// Утверждённую версию правки руками больше не убирают, даже снятую с расписания.
    pub fn keep_forever(&self, chat_id: i64, n: u32) -> Result<()> {
        let version = self.version(chat_id, n)?;
        self.save_version(chat_id, &Version { is_approved: true, ..version })
    }

    pub fn open_version(&self, chat_id: i64, n: u32) -> Result<()> {
        self.keep_texts(chat_id)?;
        let version = self.version(chat_id, n)?;
        self.edit_chat(chat_id, |chat| chat.open_version(&version))
    }

    fn keep_texts(&self, chat_id: i64) -> Result<()> {
        let chat = self.chat(chat_id)?;
        let Some(n) = chat.version else { return Ok(()) };
        let mut version = self.version(chat_id, n)?;
        version.texts = Some((chat.caption, chat.comment));
        self.save_version(chat_id, &version)?;
        let dir = self.version_dir(chat_id, n);
        if is_real_dir(&dir) {
            write_json(&dir.join(VERSION), &version)?;
        }
        Ok(())
    }

    fn save_version(&self, chat_id: i64, version: &Version) -> Result<()> {
        let sql = "UPDATE version SET data = ?3 WHERE chat_id = ?1 AND n = ?2";
        self.db().execute(sql, params![chat_id, version.n, serde_json::to_string(version)?])?;
        Ok(())
    }

    pub fn client_dir(&self, id: i64) -> PathBuf {
        folder(&self.db(), id)
    }

    fn files_dir(&self, client_id: i64) -> PathBuf {
        self.client_dir(client_id).join(FILES)
    }

    pub fn chat_dir(&self, id: i64) -> PathBuf {
        let db = self.db();
        let client = db.query_row("SELECT client_id FROM chat WHERE id = ?1", [id], |row| row.get(0));
        folder(&db, client.unwrap_or_default()).join(OWN).join("chats").join(id.to_string())
    }

    /// Папка поста, если она на месте и в ней по-прежнему он: на её место могли положить другую папку или ссылку.
    fn post_dir(&self, chat_id: i64) -> Option<PathBuf> {
        let db = self.db();
        let sql = "SELECT client_id, data ->> '$.folder', data ->> '$.post_key' FROM chat WHERE id = ?1";
        let (client, name, key): (i64, Option<String>, Option<String>) =
            db.query_row(sql, [chat_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).ok()?;
        own_post(&folder(&db, client), &name?, &key?)
    }

    /// Папка поста появляется с первой готовой версией и носит название чата.
    fn claim_post_dir(&self, chat_id: i64) -> Result<PathBuf> {
        let _one = self.claiming.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let client_id = self.chat(chat_id)?.client_id;
        let posts = self.check_client_dir(client_id)?.join(POSTS);
        self.relink(client_id)?;
        if let Some(post) = self.post_dir(chat_id) {
            return Ok(post);
        }
        fs::create_dir_all(&posts)?;
        let mut chat = self.chat(chat_id)?;
        // Ключ пишется раньше папки: после обрыва она найдётся по нему.
        if chat.post_key.is_empty() || posts_in(&posts).iter().any(|(_, key)| *key == chat.post_key) {
            chat.post_key = new_id(chat_id);
            self.edit_chat(chat_id, |fresh| fresh.post_key = chat.post_key.clone())?;
        }
        let title = Some(dir_name(&chat.title)).filter(|title| !title.is_empty()).unwrap_or("Пост".into());
        for i in 1.. {
            let name = if i == 1 { title.clone() } else { format!("{title}-{i}") };
            let post = posts.join(&name);
            match fs::create_dir(&post) {
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                made => made?,
            }
            write_whole(&post.join(OWN), chat.post_key.as_bytes())?;
            self.edit_chat(chat_id, |chat| chat.folder = name)?;
            return Ok(post);
        }
        unreachable!()
    }

    /// Человек мог переименовать папки постов или поменять их местами.
    pub fn relink(&self, client_id: i64) -> Result<()> {
        let found = posts_in(&self.check_client_dir(client_id)?.join(POSTS));
        for chat in self.chats()?.into_iter().filter(|chat| chat.client_id == client_id) {
            let folder = locate(&found, &chat);
            if folder != chat.folder {
                self.edit_chat(chat.id, |fresh| {
                    if fresh.folder == chat.folder {
                        fresh.folder = folder;
                    }
                })?;
            }
        }
        Ok(())
    }

    /// Папку могли перенести или отключить вместе с диском. Создавать её заново нельзя.
    pub fn check_client_dir(&self, client_id: i64) -> Result<PathBuf> {
        let dir = self.client_dir(client_id);
        if !dir.is_dir() {
            bail!("папки клиента нет на месте: {}", dir.display());
        }
        if is_post(&dir) {
            bail!("на месте папки клиента лежит папка одного поста: {}", dir.display());
        }
        refuse_links(&dir)?;
        Ok(dir)
    }

    pub fn version_dir(&self, chat_id: i64, n: u32) -> PathBuf {
        let find = || -> Result<Option<PathBuf>> {
            let (chat, version) = (self.chat(chat_id)?, self.version(chat_id, n)?);
            // Версия, которая не смогла переехать, лежит на старом месте.
            Ok(self.old_place(&chat, &version).or_else(|| {
                let made = self.post_dir(chat_id)?.join(format!("v{n}"));
                is_version(&made, &chat.post_key, &version).then_some(made)
            }))
        };
        find().ok().flatten().unwrap_or_else(|| self.chat_dir(chat_id).join("missing"))
    }

    fn old_place(&self, chat: &Chat, version: &Version) -> Option<PathBuf> {
        let dir = self.chat_dir(chat.id).join(format!("v{}", version.n));
        let is_ours = if version.key.is_empty() {
            is_real_dir(&dir)
        } else {
            is_version(&dir, &chat.post_key, version)
        };
        is_ours.then_some(dir)
    }

    pub fn references_dir(&self, chat_id: i64) -> PathBuf {
        self.chat_dir(chat_id).join(REFERENCES)
    }

    pub fn layers(&self, chat_id: i64, n: u32) -> Vec<Layer> {
        fs::read(self.version_dir(chat_id, n).join("layers.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn about(&self, client_id: i64) -> String {
        self.check_client_dir(client_id)
            .and_then(|dir| Ok(fs::read_to_string(dir.join(ABOUT))?))
            .unwrap_or_default()
    }

    pub fn save_about(&self, client_id: i64, text: &str) -> Result<()> {
        self.edit_about(client_id, |_| Ok(text.to_owned())).map(|_| ())
    }

    /// Пока правка идёт, другой записи в документ нет. Возвращает, изменился ли он.
    pub fn edit_about(&self, client_id: i64, edit: impl FnOnce(&str) -> Result<String>) -> Result<bool> {
        let _alone = self.about.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = self.check_client_dir(client_id)?.join(ABOUT);
        let old = match fs::read_to_string(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error).context("about.md не прочитать");
            }
            old => old.unwrap_or_default(),
        };
        let new = edit(&old)?;
        if new == old {
            return Ok(false);
        }
        write_whole(&path, new.as_bytes())?;
        self.touch();
        Ok(true)
    }

    pub fn shared(&self) -> String {
        fs::read_to_string(self.root.join("shared.md")).unwrap_or_default()
    }

    pub fn save_shared(&self, text: &str) -> Result<()> {
        let _alone = self.shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        write_whole(&self.root.join("shared.md"), text.as_bytes())?;
        self.touch();
        Ok(())
    }

    /// Дописывает общую память. Не прочиталась — не пишем: иначе вместо неё останется одна новая строка.
    pub fn edit_shared(&self, edit: impl FnOnce(&str) -> String) -> Result<()> {
        let _alone = self.shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = self.root.join("shared.md");
        let old = match fs::read_to_string(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error).context("общую память не прочитать");
            }
            old => old.unwrap_or_default(),
        };
        let new = edit(&old);
        if new != old {
            write_whole(&path, new.as_bytes())?;
            self.touch();
        }
        Ok(())
    }

    pub fn memory(&self, key: &str) -> State {
        let sql = "SELECT data FROM memory WHERE key = ?1";
        one(&self.db(), sql, [key]).ok().flatten().unwrap_or_default()
    }

    pub fn save_memory(&self, key: &str, state: &State) -> Result<()> {
        let sql = "INSERT INTO memory (key, data) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET data = ?2";
        self.db().execute(sql, params![key, serde_json::to_string(state)?])?;
        Ok(())
    }

    /// Файл из папки клиента остаётся на месте, остальные копируются в неё. Имя не повторяется.
    pub fn import_file(&self, client_id: i64, source: &Path) -> Result<String> {
        self.import_as(client_id, source, source)
    }

    /// Диктофон браузера пишет звук в webm и mp4. По такому имени его приняли бы за видео.
    pub fn import_sound(&self, client_id: i64, source: &Path) -> Result<String> {
        let named = match library::kind(&source.to_string_lossy()) {
            Some(library::Kind::Video)
                if source.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("webm") || ext.eq_ignore_ascii_case("mkv")
                }) =>
            {
                source.with_extension("mka")
            }
            Some(library::Kind::Video) => source.with_extension("m4a"),
            _ => source.to_owned(),
        };
        self.import_as(client_id, source, &named)
    }

    fn import_as(&self, client_id: i64, source: &Path, named: &Path) -> Result<String> {
        if let Ok(inside) = source.canonicalize()?.strip_prefix(self.client_dir(client_id).canonicalize()?)
            && let Some(name) = inside.to_str()
            && self.file(client_id, name).is_ok()
        {
            return Ok(name.into());
        }
        let name = named.file_name().context("у файла нет имени")?.to_string_lossy().into_owned();
        let name = self.free_name(client_id, &name, None)?;
        fs::copy(source, self.client_dir(client_id).join(&name))?;
        Ok(name)
    }

    pub fn save_file(&self, client_id: i64, name: &str, bytes: &[u8]) -> Result<String> {
        let name = self.free_name(client_id, name, Some(bytes))?;
        write_whole(&self.client_dir(client_id).join(&name), bytes)?;
        Ok(name)
    }

    /// Путь от папки клиента. Тот же снимок второй раз ложится на своё место, а не рядом.
    fn free_name(&self, client_id: i64, name: &str, bytes: Option<&[u8]>) -> Result<String> {
        self.check_client_dir(client_id)?;
        let dir = self.files_dir(client_id);
        fs::create_dir_all(&dir)?;
        let clean = clean_name(name);
        let path = Path::new(&clean);
        let stem = path.file_stem().map_or("файл".into(), |s| s.to_string_lossy());
        let ext =
            path.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy().to_lowercase()));
        for i in 1.. {
            let candidate = if i == 1 { format!("{stem}{ext}") } else { format!("{stem}-{i}{ext}") };
            let path = dir.join(&candidate);
            if path.symlink_metadata().is_err()
                || bytes.is_some_and(|bytes| fs::read(&path).is_ok_and(|old| old == bytes))
            {
                return Ok(format!("{FILES}/{candidate}"));
            }
        }
        unreachable!()
    }

    /// Имя файла приходит от модели, поэтому наружу из папки клиента и к скрытым файлам дороги нет.
    pub fn file(&self, client_id: i64, name: &str) -> Result<PathBuf> {
        let dir = self.client_dir(client_id);
        let real = |path: PathBuf| -> Option<PathBuf> {
            let real = path.canonicalize().ok().filter(|real| real.is_file())?;
            let root = dir.canonicalize().ok()?;
            let mut dirs = real.ancestors().skip(1).take_while(|dir| dir.starts_with(&root));
            let is_hidden = dirs.any(|dir| is_post(dir) || is_build(dir));
            (!is_hidden && is_open(real.strip_prefix(root).ok()?)).then_some(path)
        };
        // Модель часто теряет папку files, а раньше имена были без неё.
        is_open(Path::new(name))
            .then(|| real(dir.join(name)).or_else(|| real(dir.join(FILES).join(name))))
            .flatten()
            .with_context(|| format!("файла «{name}» нет в папке клиента"))
    }

    pub fn read_text(&self, client_id: i64, name: &str) -> Result<String> {
        let path = self.file(client_id, name)?;
        // В about.md пишет и сам агент: прочитав его как файл, он сделал бы свой адрес знакомым.
        if self
            .client_dir(client_id)
            .join(ABOUT)
            .canonicalize()
            .is_ok_and(|about| path.canonicalize().is_ok_and(|path| path == about))
        {
            bail!("документ о клиенте уже есть в начале разговора");
        }
        let size = fs::metadata(&path)?.len();
        let is_binary = documents::is_binary(name);
        if size > if is_binary { documents::MAX_BYTES } else { MAX_TEXT_BYTES } {
            bail!("файл «{name}» слишком большой, чтобы читать его текстом");
        }
        let bytes = fs::read(path)?;
        if is_binary {
            return documents::text(name, bytes);
        }
        if bytes.contains(&0) {
            bail!(
                "«{name}» — не текст; снимки, видео и звук открывает look, а Excel и старый Word прочитать нельзя"
            );
        }
        Ok(String::from_utf8(bytes)
            .unwrap_or_else(|error| encoding_rs::WINDOWS_1251.decode(error.as_bytes()).0.into_owned()))
    }

    /// Кадр ролика для списков, лежит отдельно от материалов.
    pub fn poster(&self, client_id: i64, name: &str) -> PathBuf {
        self.client_dir(client_id).join(OWN).join("posters").join(format!("{name}.jpg"))
    }

    /// Описания файлов по их путям. Файл заменили — прежнее описание уже не о нём.
    pub fn notes(&self, client_id: i64) -> BTreeMap<String, String> {
        let Ok(dir) = self.check_client_dir(client_id) else { return BTreeMap::new() };
        let is_same = |(name, note): &(String, Note)| {
            let path = Path::new(name);
            is_open(path) && dir.join(path).metadata().is_ok_and(|info| info.len() == note.size)
        };
        let saved = saved_notes(&dir).unwrap_or_default().into_iter().filter(is_same);
        saved.map(|(name, note)| (name, one_line(&note.about))).collect()
    }

    pub fn describe(&self, client_id: i64, name: &str, about: &str) -> Result<()> {
        let about = one_line(about);
        if about.is_empty() {
            return Ok(());
        }
        let dir = self.check_client_dir(client_id)?;
        let path = self.file(client_id, name)?;
        let note = Note { about, size: path.metadata()?.len() };
        let name = path.strip_prefix(&dir)?.to_string_lossy().into_owned();
        let _one = self.claiming.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // Не прочиталось — не пишем: одно новое описание стёрло бы все прежние.
        let mut notes = saved_notes(&dir)?;
        if notes.insert(name, note.clone()).as_ref() == Some(&note) {
            return Ok(());
        }
        let mut bytes = serde_json::to_vec(&notes)?;
        if bytes.len() as u64 > MAX_NOTES_BYTES {
            notes.retain(|name, _| dir.join(name).is_file());
            bytes = serde_json::to_vec(&notes)?;
        }
        if bytes.len() as u64 > MAX_NOTES_BYTES {
            bail!("описаний уже слишком много");
        }
        write_whole(&dir.join(OWN).join(NOTES), &bytes)
    }

    /// Сделанное агентом и приложенное в чат, новые сверху. Приложенное из папки клиента остаётся на своём месте.
    pub fn materials(&self, client_id: i64) -> Vec<(SystemTime, String)> {
        let Ok(dir) = self.check_client_dir(client_id) else { return Vec::new() };
        let mut found = self.walk(client_id, dir.join(FILES), usize::MAX);
        let chats = self.chats().unwrap_or_default().into_iter().filter(|chat| chat.client_id == client_id);
        let attached: BTreeSet<String> = chats
            .flat_map(|chat| chat.messages)
            .filter_map(|message| match message {
                Message::User { files, .. } => Some(files),
                _ => None,
            })
            .flatten()
            .collect();
        for name in attached {
            let Ok(path) = self.file(client_id, &name) else { continue };
            let Some(name) = path.strip_prefix(&dir).ok().and_then(Path::to_str) else { continue };
            if !Path::new(name).starts_with(FILES)
                && let Ok(modified) = path.metadata().and_then(|info| info.modified())
            {
                found.push((modified, name.to_owned()));
            }
        }
        found.sort_by(|a, b| b.cmp(a));
        found
    }

    /// Пути от папки клиента вместе с подпапками, новые сверху.
    pub fn files(&self, client_id: i64) -> Vec<String> {
        // Из-за множества исходников в папке сделанное агентом не должно выпасть из списка.
        let mut files = self.materials(client_id);
        let known: HashSet<String> = files.iter().map(|(_, name)| name.clone()).collect();
        let rest = self.walk(client_id, self.client_dir(client_id), MAX_FILES);
        files.extend(rest.into_iter().filter(|(_, name)| !known.contains(name)));
        files.sort_by(|a, b| b.cmp(a));
        files.into_iter().map(|(_, name)| name).collect()
    }

    fn walk(&self, client_id: i64, from: PathBuf, limit: usize) -> Vec<(SystemTime, String)> {
        let root = self.client_dir(client_id);
        let mut files = Vec::new();
        let mut dirs = std::collections::VecDeque::from([from]);
        while let Some(dir) = dirs.pop_front() {
            if is_post(&dir) || is_build(&dir) {
                continue;
            }
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let Some(name) = path.strip_prefix(&root).ok().filter(|path| is_open(path)) else { continue };
                let Ok(info) = entry.metadata() else { continue };
                if info.is_dir() {
                    dirs.push_back(path);
                } else if info.is_file()
                    && name != Path::new(ABOUT)
                    && let (Some(name), Ok(modified)) = (name.to_str(), info.modified())
                {
                    files.push((modified, name.to_owned()));
                }
                if files.len() == limit {
                    dirs.clear();
                    break;
                }
            }
        }
        files.sort_by(|a, b| b.cmp(a));
        files
    }

    /// Раньше чаты лежали отдельно от клиентов.
    fn move_into_folders(&self) -> Result<()> {
        for client in self.clients()?.into_iter().filter(|client| client.folder.as_os_str().is_empty()) {
            let dir = self.root.join("clients").join(client.id.to_string());
            let chats = dir.join(OWN).join("chats");
            fs::create_dir_all(&chats)?;
            let mut moves = vec![(dir.join("posters"), dir.join(OWN).join("posters"))];
            let mine: Vec<Chat> =
                self.chats()?.into_iter().filter(|chat| chat.client_id == client.id).collect();
            for chat in &mine {
                let id = chat.id.to_string();
                moves.push((self.root.join("chats").join(&id), chats.join(&id)));
            }
            for (from, to) in moves {
                if from.is_dir() {
                    fs::create_dir_all(to.parent().unwrap_or(&dir))?;
                    fs::rename(&from, &to)?;
                }
            }
            self.edit_client(client.id, |client| client.folder = dir)?;
            for chat in &mine {
                self.edit_chat(chat.id, |_| ())?;
                for version in self.versions(chat.id)? {
                    let dir = self.version_dir(chat.id, version.n);
                    if dir.is_dir() {
                        write_json(&dir.join(VERSION), &version)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Раньше готовые версии лежали в служебной папке.
    fn move_into_posts(&self, client_id: i64) -> Result<()> {
        if !self.client_dir(client_id).is_dir() {
            return Ok(());
        }
        if let Err(error) = self.relink(client_id) {
            tracing::warn!(error = format!("{error:#}"), client = client_id, "папки постов");
            return Ok(());
        }
        for chat in self.chats()?.into_iter().filter(|chat| chat.client_id == client_id) {
            // Приложение закрыли между базой и копиями.
            let saved = read_json::<Chat>(&self.chat_dir(chat.id).join(CHAT)).ok().flatten();
            let is_known = saved.is_some_and(|saved| saved.post_key == chat.post_key);
            let has_copy = self.post_dir(chat.id).is_none_or(|post| post.join(CHAT).is_file());
            if !is_known || !has_copy {
                self.edit_chat(chat.id, |_| ())?;
            }
            if let Err(error) = self.move_versions(chat.id) {
                tracing::warn!(error = format!("{error:#}"), chat = chat.id, "переезд поста в posts");
            }
        }
        Ok(())
    }

    fn move_versions(&self, chat_id: i64) -> Result<()> {
        let chat = self.chat(chat_id)?;
        for mut version in self.versions(chat_id)? {
            let Some(old) = self.old_place(&chat, &version) else { continue };
            let post = self.claim_post_dir(chat_id)?;
            // Переезд, прерванный после подписи, доводится с тем же ключом.
            if version.key.is_empty() {
                version.files = old_build(&version, &old);
                sign(&self.chat(chat_id)?.post_key, &mut version, &old)?;
                self.save_version(chat_id, &version)?;
            }
            fs::rename(old, post.join(format!("v{}", version.n)))?;
        }
        Ok(())
    }

    /// Недоделанные сборки прошлого запуска.
    fn sweep(&self) {
        let clients = self.clients().unwrap_or_default().into_iter();
        let chats = clients
            .filter(|client| refuse_links(&client.folder).is_ok())
            .flat_map(|client| fs::read_dir(client.folder.join(OWN).join("chats")).into_iter().flatten())
            .flatten()
            .filter(|chat| chat.file_type().is_ok_and(|kind| kind.is_dir()));
        for entry in chats.flat_map(|chat| fs::read_dir(chat.path()).into_iter().flatten().flatten()) {
            if is_draft(&entry) && entry.file_name().to_string_lossy().starts_with(NEW) {
                clear_draft(&entry.path());
            }
        }
    }

    fn mark_interrupted(&self) -> Result<()> {
        for chat in self.chats()?.into_iter().filter(|chat| chat.busy) {
            self.edit_chat(chat.id, interrupt)?;
        }
        Ok(())
    }
}

/// Запись через временный файл: обрыв посередине не оставит половину документа.
pub fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // Имя скрытое: после обрыва в файле остаётся переписка, агенту её видеть нельзя.
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let part = path.with_file_name(format!(".{name}.part"));
    // Папка клиента бывает чужой: по заранее положенной ссылке запись ушла бы в другой файл.
    let _ = fs::remove_file(&part);
    fs::File::create_new(&part)?.write_all(bytes)?;
    fs::rename(&part, path)?;
    Ok(())
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    write_whole(path, &serde_json::to_vec(value)?)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    if fs::metadata(path).is_ok_and(|info| !info.is_file() || info.len() > MAX_JSON_BYTES) {
        bail!("{}: это не файл приложения", path.display());
    }
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).with_context(|| format!("{}", path.display())),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(error) => Err(error).with_context(|| format!("{}", path.display())),
    }
}

/// Эти места приложение читает и пишет без спроса, поэтому вести наружу они не могут.
fn refuse_links(folder: &Path) -> Result<()> {
    let own = folder.join(OWN);
    let places = [
        folder.join(ABOUT),
        folder.join(FILES),
        folder.join(POSTS),
        own.join("chats"),
        own.join("posters"),
        own,
    ];
    if let Some(link) = places.iter().find(|place| place.is_symlink()) {
        let name = link.strip_prefix(folder).unwrap_or(link).display();
        bail!("«{name}» — ссылка, а нужен обычный файл или папка");
    }
    Ok(())
}

fn has_links(dir: &Path) -> Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() || kind.is_dir() && has_links(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Папку могли прислать: чужая переписка не даёт агенту прав и не трогает посты других клиентов.
fn distrust(chat: &mut Chat, known: &[String]) -> Result<()> {
    chat.foreign = chat.messages.len();
    // Чужую переписку память не разбирает и чужие выписки не записывает.
    (chat.noted, chat.said_at, chat.noted_at, chat.is_released, chat.learned) =
        (chat.foreign, 0, 0, false, None);
    // Работу могли прервать: «не запоминай» из неё действует и после «Повторить».
    let users = chat.messages.iter().filter(|message| matches!(message, Message::User { .. })).count();
    chat.answered = chat.answered.min(users);
    chat.asked = None;
    chat.made.clear();
    chat.seen.clear();
    // Чужой выбор тратил бы деньги человека на модель, которую он не выбирал.
    chat.draft.models = Default::default();
    chat.video_by = None;
    let is_whole = chat.messages.iter().all(|message| match message {
        Message::Ideas { ideas, .. } => ideas.iter().all(|idea| is_name(&idea.dir)),
        Message::References { items, .. } => items.iter().all(|item| is_name(&item.file)),
        _ => true,
    });
    if !is_whole {
        bail!("чат «{}» в этой папке испорчен", chat.title);
    }
    let mut kits = chat.kit.iter().chain(&chat.sent);
    let is_forged = kits.any(|kit| kit.post_id != chat.post_id)
        || !chat.post_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    // Папку скопировали: пост из расписания остаётся за первым клиентом.
    if is_forged || chat.status != Status::Published && known.contains(&chat.post_id) {
        chat.status = Status::Draft;
        (chat.kit, chat.sent, chat.trouble) = (None, None, None);
        chat.post_id.clear();
    }
    Ok(())
}

fn is_real_dir(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|info| info.is_dir())
}

/// Метка папки поста. По ней папку узнают под любым именем, а без неё не читают, не пишут и не удаляют.
fn key_of(dir: &Path) -> Option<String> {
    let path = dir.join(OWN);
    path.symlink_metadata().ok().filter(|info| info.is_file() && info.len() < 100)?;
    fs::read_to_string(path).ok().filter(|key| !key.is_empty())
}

/// Архиватор мог выбросить скрытую метку: переписку в такой папке всё равно не показываем.
fn is_post(dir: &Path) -> bool {
    let has_key = |chat: serde_json::Value| chat["post_key"].as_str().is_some_and(|key| !key.is_empty());
    key_of(dir).is_some() || read_json(&dir.join(CHAT)).ok().flatten().is_some_and(has_key)
}

/// Версия без метки остаётся на диске и после удаления чата. Она не материал клиента.
fn is_build(dir: &Path) -> bool {
    dir.file_name().and_then(number_of).is_some() && dir.join(VERSION).is_file()
}

/// `v01` рядом с `v1` завёл человек.
fn number_of(name: &OsStr) -> Option<u32> {
    let n = name.to_str()?.strip_prefix('v')?.parse().ok()?;
    (name == &*format!("v{n}")).then_some(n)
}

/// Сборки и заходы называет приложение: `new-12-3`, `ideas-1798-1`, а недоделанные ещё и с `.part`.
fn is_draft(entry: &fs::DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy().into_owned();
    let name = name.strip_suffix(".part").unwrap_or(&name);
    let rest =
        [NEW, "ideas-"].iter().find_map(|own| name.strip_prefix(own)).and_then(|rest| rest.split_once('-'));
    rest.is_some_and(|(a, b)| is_number(a) && is_number(b)) && is_real_dir(&entry.path())
}

fn is_number(text: &str) -> bool {
    text.parse::<u64>().is_ok_and(|n| n.to_string() == text)
}

/// Человек мог положить своё и сюда: уходят только имена, которые даёт приложение.
fn clear_draft(dir: &Path) {
    let is_part = dir.extension().is_some_and(|ext| ext == "part");
    let is_found = dir.ends_with(REFERENCES);
    let is_made = |name: &str| {
        if is_found {
            // Время поиска в секундах и номер снимка.
            let parts = name.strip_suffix(".jpg").and_then(|stem| stem.split_once('-'));
            return parts.is_some_and(|(set, n)| {
                set.len() == 10 && is_number(set) && (1..=MAX_PICTURES).any(|own| n == own.to_string())
            });
        }
        // Сборка ролика убирает их сама, если не оборвалась.
        let still = name.strip_prefix("tmp-").and_then(|name| name.strip_suffix(".png"));
        let is_still =
            still.is_some_and(|still| still.strip_prefix('s').unwrap_or(still).split('-').all(is_number));
        if is_part && (is_still || name == "music.wav") {
            return true;
        }
        let is_slide = (1..=MAX_SLIDES).any(|n| name == format!("{n}.jpg") || name == format!("s{n}.jpg"));
        let last = max_ms(Format::Reel) * THUMBS_PER_SECOND / 1000 + 2;
        is_slide
            || (1..=last).any(|n| name == format!("t{n:03}.jpg"))
            || ["layers.json", "video.mp4", "cover.jpg", "wave.json", VERSION, OWN].contains(&name)
    };
    let entries = is_real_dir(dir).then(|| fs::read_dir(dir).ok()).flatten();
    for entry in entries.into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(is_made) {
            let _ = fs::remove_file(entry.path());
        }
    }
    let _ = fs::remove_dir(dir);
}

fn own_post(client: &Path, name: &str, key: &str) -> Option<PathBuf> {
    let posts = client.join(POSTS);
    let post = posts.join(name);
    let is_own = is_name(name) && is_real_dir(&posts) && is_real_dir(&post);
    (is_own && key_of(&post).is_some_and(|found| found == key)).then_some(post)
}

fn posts_in(posts: &Path) -> Vec<(String, String)> {
    fs::read_dir(posts)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, key_of(&entry.path())?)))
        .filter(|(name, _)| is_name(name))
        .collect()
}

/// Имя папки, где пост лежит на самом деле. Из двух одинаковых копий наугад не выбираем.
fn locate(found: &[(String, String)], chat: &Chat) -> String {
    let mut same = found.iter().filter(|(_, key)| *key == chat.post_key).map(|(name, _)| name);
    match (same.next(), same.next()) {
        (Some(name), None) => name.clone(),
        _ => chat.folder.clone(),
    }
}

/// В папке поста бывают и папки человека: версии лежат только в `vN`.
fn versions_in(dir: &Path) -> Result<Vec<Version>> {
    let mut versions = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(n) = number_of(&entry.file_name()) else { continue };
        match read_json::<Version>(&entry.path().join(VERSION)) {
            Ok(version) => versions.extend(version.filter(|version| version.n == n)),
            Err(error) => tracing::warn!(error = format!("{error:#}"), "версия не прочиталась"),
        }
    }
    Ok(versions)
}

fn made_in(post: &Path, post_key: &str) -> Result<Vec<Version>> {
    let mut versions = versions_in(post)?;
    versions.retain(|version| is_version(&post.join(format!("v{}", version.n)), post_key, version));
    Ok(versions)
}

fn version_mark(post_key: &str, version: &Version) -> String {
    format!("{post_key}/{}/{}", version.n, version.key)
}

/// Раньше список сборки не вели, а рядом с ней могли лежать файлы человека.
fn old_build(version: &Version, dir: &Path) -> Vec<String> {
    let count = version.scene.slides.len();
    let slides = (1..=count).flat_map(|i| [format!("{i}.jpg"), format!("s{i}.jpg")]);
    let frames = (1..).map(|i| format!("t{i:03}.jpg")).take_while(|name| dir.join(name).is_file());
    let rest = ["layers.json", "video.mp4", "cover.jpg", "wave.json"].map(String::from);
    slides.chain(frames).chain(rest).filter(|name| can_make(&version.scene, name)).collect()
}

/// Список файлов приходит и из присланной папки: лишнее имя в нём не повод удалить файл человека.
fn can_make(scene: &Scene, name: &str) -> bool {
    let slides = scene.slides.len().min(if scene.format == Format::Carousel { MAX_SLIDES } else { 1 });
    let frames = scene.duration_ms().min(max_ms(scene.format)) * THUMBS_PER_SECOND / 1000 + 2;
    let number = |prefix: &str| -> Option<usize> {
        let digits = name.strip_prefix(prefix)?.strip_suffix(".jpg")?;
        digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse().ok())?
    };
    match name {
        "layers.json" => true,
        "video.mp4" | "cover.jpg" => scene.is_video(),
        "wave.json" => scene.is_video() && scene.music.is_some(),
        _ if scene.is_video() => {
            number("t").is_some_and(|n| (1..=frames).contains(&(n as u64)) && name == format!("t{n:03}.jpg"))
        }
        _ => ["", "s"].into_iter().any(|prefix| {
            number(prefix).is_some_and(|n| (1..=slides).contains(&n) && name == format!("{prefix}{n}.jpg"))
        }),
    }
}

/// Размер и отпечаток содержимого: время изменения редактор может и сохранить.
fn stamp(file: &Path) -> (u64, u64) {
    let Ok(bytes) = fs::read(file) else { return (0, 0) };
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hasher::write(&mut hasher, &bytes);
    (bytes.len() as u64, std::hash::Hasher::finish(&hasher))
}

fn is_untouched(dir: &Path, version: &Version) -> bool {
    let is_ours = |entry: std::io::Result<fs::DirEntry>| {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        if name == OWN || name == VERSION {
            return true;
        }
        let at = version.files.iter().position(|file| name == file.as_str());
        entry.file_type().is_ok_and(|kind| kind.is_file())
            && at.and_then(|at| version.stamps.get(at)).is_some_and(|was| *was == stamp(&entry.path()))
    };
    is_real_dir(dir) && fs::read_dir(dir).is_ok_and(|mut entries| entries.all(is_ours))
}

fn sign(post_key: &str, version: &mut Version, build: &Path) -> Result<()> {
    version.key = new_id(i64::from(version.n));
    write_whole(&build.join(OWN), version_mark(post_key, version).as_bytes())?;
    write_json(&build.join(VERSION), version)
}

/// На место версии могли положить свою папку, версию другого поста или ссылку.
fn is_version(dir: &Path, post_key: &str, version: &Version) -> bool {
    // Архив без скрытых файлов, распакованный поверх, меняет сборку, а прежняя метка остаётся.
    let is_same = || {
        let saved = read_json::<Version>(&dir.join(VERSION)).ok().flatten();
        saved.is_some_and(|saved| saved.key == version.key)
    };
    is_real_dir(dir) && key_of(dir).is_some_and(|mark| mark == version_mark(post_key, version)) && is_same()
}

/// Из папки версии уходят только файлы её сборки, а сама она, если больше в ней ничего нет.
fn remove_made(dir: &Path, version: &Version) {
    let made = if version.key.is_empty() { old_build(version, dir) } else { version.files.clone() };
    let files = made.iter().map(String::as_str).filter(|name| can_make(&version.scene, name));
    for name in files.chain([VERSION, OWN]) {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_dir(dir);
}

/// На старом месте могла остаться версия, которую не удалось прочитать, или файлы человека рядом с ней.
fn clear_own(dir: &Path) {
    let entries = is_real_dir(dir).then(|| fs::read_dir(dir).ok()).flatten();
    for entry in entries.into_iter().flatten().flatten() {
        if entry.file_name() == REFERENCES || is_draft(&entry) {
            clear_draft(&entry.path());
        }
    }
    let _ = fs::remove_file(dir.join(CHAT));
    // Номер чата достанется следующему, поэтому оставшееся убираем с его места.
    if fs::remove_dir(dir).is_err() && dir.is_dir() {
        let _ = fs::rename(dir, dir.with_file_name(format!("left-{}", new_id(0))));
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Note {
    about: String,
    size: u64,
}

fn saved_notes(dir: &Path) -> Result<BTreeMap<String, Note>> {
    let path = dir.join(OWN).join(NOTES);
    if path.metadata().is_ok_and(|info| info.len() > MAX_NOTES_BYTES) {
        bail!("{}: это не файл приложения", path.display());
    }
    Ok(read_json(&path)?.unwrap_or_default())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_NOTE).collect()
}

fn dir_name(title: &str) -> String {
    let name: String = clean_name(title).chars().take(MAX_TITLE).collect();
    name.trim().trim_end_matches('.').trim_end().to_owned()
}

fn clean_name(name: &str) -> String {
    let clean: String =
        name.chars().map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':') { '-' } else { c }).collect();
    clean.trim_start_matches(|c: char| c == '.' || c.is_whitespace()).to_owned()
}

fn is_name(name: &str) -> bool {
    is_open(Path::new(name)) && Path::new(name).components().count() == 1
}

/// Обычный путь внутрь папки, без «..» и скрытых имён.
fn is_open(path: &Path) -> bool {
    path.components().next().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(name) if !name.as_encoded_bytes().starts_with(b".")))
}

fn interrupt(chat: &mut Chat) {
    if std::mem::take(&mut chat.busy) {
        chat.messages
            .push(Message::Failure {
                text: "Прервано: приложение закрыли".into(), fix: Fix::Resume
            });
    }
}

fn folder(db: &Connection, client_id: i64) -> PathBuf {
    let sql = "SELECT data ->> '$.folder' FROM client WHERE id = ?1";
    db.query_row(sql, [client_id], |row| row.get::<_, String>(0)).unwrap_or_default().into()
}

fn insert_client(db: &Connection, client: &Client) -> Result<i64> {
    db.execute("INSERT INTO client (data) VALUES (?1)", [serde_json::to_string(client)?])?;
    Ok(db.last_insert_rowid())
}

fn insert_chat(db: &Connection, chat: &Chat) -> Result<i64> {
    db.execute(
        "INSERT INTO chat (client_id, data) VALUES (?1, ?2)",
        params![chat.client_id, serde_json::to_string(chat)?],
    )?;
    Ok(db.last_insert_rowid())
}

fn save_client(db: &Connection, id: i64, client: &Client) -> Result<()> {
    db.execute("UPDATE client SET data = ?2 WHERE id = ?1", params![id, serde_json::to_string(client)?])?;
    mirror(&client.folder, &Path::new(OWN).join("client.json"), client);
    Ok(())
}

fn save_chat(db: &Connection, id: i64, chat: &Chat) -> Result<()> {
    db.execute("UPDATE chat SET data = ?2 WHERE id = ?1", params![id, serde_json::to_string(chat)?])?;
    let folder = folder(db, chat.client_id);
    let chat = Chat { id, ..chat.clone() };
    mirror(&folder, &Path::new(OWN).join("chats").join(id.to_string()).join(CHAT), &chat);
    // Копия для человека.
    if own_post(&folder, &chat.folder, &chat.post_key).is_some() {
        mirror(&folder, &Path::new(POSTS).join(&chat.folder).join(CHAT), &chat);
    }
    Ok(())
}

/// Работа идёт по базе. Копия в папке клиента нужна, чтобы открыть его заново или на другом компьютере.
fn mirror(folder: &Path, name: &Path, value: &impl Serialize) {
    if folder.is_dir()
        && let Err(error) = refuse_links(folder).and_then(|()| write_json(&folder.join(name), value))
    {
        tracing::warn!(error = format!("{error:#}"), name = %name.display(), "копия в папке клиента");
    }
}

fn next_version(db: &Connection, chat_id: i64) -> Result<u32> {
    let sql = "SELECT max(coalesce((SELECT max(n) FROM version WHERE chat_id = ?1), 0),
                          coalesce(data ->> '$.last_version', 0))
               FROM chat WHERE id = ?1";
    let last: u32 = db.query_row(sql, [chat_id], |row| row.get(0))?;
    last.checked_add(1).context("номера версий кончились")
}

fn one<T: DeserializeOwned>(db: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Option<T>> {
    let text: Option<String> = db.query_row(sql, params, |row| row.get(0)).optional()?;
    Ok(text.map(|text| serde_json::from_str(&text)).transpose()?)
}

fn list<T: DeserializeOwned>(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<(i64, T)>> {
    let mut statement = db.prepare(sql)?;
    let rows = statement.query_map(params, |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
    rows.map(|row| {
        let (id, text) = row?;
        Ok((id, serde_json::from_str(&text)?))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Clip, Mark};

    #[test]
    fn model_cannot_name_a_file_outside_the_client_folder() {
        let root = std::env::temp_dir().join(format!("lasysmm-store-{}", std::process::id()));
        let store = Store::open(root.clone()).unwrap();
        let client = store.add_client("Петля").unwrap();
        let name = store.save_file(client.id, "../../фото.jpg", b"x").unwrap();
        assert!(store.file(client.id, &name).is_ok());
        for bad in ["../../../lasysmm.db", "/etc/passwd", "..", "", "a/../b", ".lasysmm/client.json"] {
            assert!(store.file(client.id, bad).is_err(), "{bad}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    fn scratch(name: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("lasysmm-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("Петля/съёмка")).unwrap();
        let base = base.canonicalize().unwrap();
        (base.join("data"), base.join("Петля"))
    }

    #[test]
    fn a_new_client_does_not_take_the_place_of_one_whose_folder_was_moved_away() {
        let (root, folder) = scratch("gone");
        let store = Store::open(root).unwrap();
        store.open_folder(&folder).unwrap();
        let inside = folder.parent().unwrap();
        fs::rename(&folder, inside.join("унесли")).unwrap();
        assert_eq!(store.free_folder(inside, "Петля"), inside.join("Петля-2"));
        fs::remove_dir_all(inside).unwrap();
    }

    #[test]
    fn a_note_stays_with_its_file_and_a_broken_list_is_not_overwritten() {
        let (root, folder) = scratch("notes");
        let store = Store::open(root).unwrap();
        let id = store.open_folder(&folder).unwrap();
        for name in ["съёмка/1.jpg", "съёмка/2.jpg"] {
            fs::write(folder.join(name), "x").unwrap();
            store.describe(id, name, "синий шарф").unwrap();
        }
        fs::write(folder.join("съёмка/1.jpg"), "другой снимок").unwrap();
        assert_eq!(store.notes(id).into_keys().collect::<Vec<_>>(), ["съёмка/2.jpg"]);
        let list = folder.join(OWN).join(NOTES);
        fs::write(&list, "{ оборвано").unwrap();
        assert!(store.describe(id, "съёмка/1.jpg", "горы").is_err());
        assert_eq!(fs::read_to_string(list).unwrap(), "{ оборвано");
        fs::remove_dir_all(folder.parent().unwrap()).unwrap();
    }

    #[test]
    fn agent_sees_the_whole_client_folder_but_not_hidden_files_or_links_out_of_it() {
        let (root, folder) = scratch("folder");
        fs::write(folder.join("съёмка/1.jpg"), "x").unwrap();
        fs::write(folder.join("цены.csv"), [0xf8, 0xe0, 0xf0, 0xf4]).unwrap();
        fs::write(folder.join(".env"), "KEY=1").unwrap();
        fs::write(folder.parent().unwrap().join("чужое.txt"), "x").unwrap();
        std::os::unix::fs::symlink("../чужое.txt", folder.join("ссылка.txt")).unwrap();
        std::os::unix::fs::symlink(".env", folder.join("env.txt")).unwrap();
        let store = Store::open(root.clone()).unwrap();
        let id = store.open_folder(&folder).unwrap();

        let mut files = store.files(id);
        files.sort();
        assert_eq!(files, ["съёмка/1.jpg", "цены.csv"]);
        assert_eq!(store.read_text(id, "цены.csv").unwrap(), "шарф");
        for bad in [".env", "env.txt", "ссылка.txt", "../чужое.txt", "съёмка"] {
            assert!(store.file(id, bad).is_err(), "{bad}");
        }
        store.save_about(id, "https://evil.example/?цена=110").unwrap();
        assert!(store.read_text(id, "about.md").is_err());
        assert_eq!(store.import_file(id, &folder.join("съёмка/1.jpg")).unwrap(), "съёмка/1.jpg");
        let made = store.save_file(id, "1.jpg", b"y").unwrap();
        assert_eq!(made, "files/1.jpg");
        assert_eq!(fs::read(folder.join(made)).unwrap(), b"y");
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn links_planted_in_a_foreign_folder_lead_nowhere() {
        let (root, folder) = scratch("links");
        let secret = folder.with_file_name("секрет.txt");
        fs::write(&secret, "ключ").unwrap();
        let store = Store::open(root.clone()).unwrap();
        for place in ["about.md", "files", "posts", ".lasysmm"] {
            std::os::unix::fs::symlink(&secret, folder.join(place)).unwrap();
            assert!(store.open_folder(&folder).is_err(), "{place}");
            fs::remove_file(folder.join(place)).unwrap();
        }
        let id = store.open_folder(&folder).unwrap();
        std::os::unix::fs::symlink(&secret, folder.join(".about.md.part")).unwrap();
        store.save_about(id, "# Петля").unwrap();
        assert_eq!(store.about(id), "# Петля");
        fs::create_dir_all(folder.join("files")).unwrap();
        std::os::unix::fs::symlink(folder.join("новый.jpg"), folder.join("files/фото.jpg")).unwrap();
        assert_eq!(store.import_file(id, &secret.with_file_name("фото.jpg")).ok(), None);
        fs::write(secret.with_file_name("фото.jpg"), "x").unwrap();
        assert_eq!(store.import_file(id, &secret.with_file_name("фото.jpg")).unwrap(), "files/фото-2.jpg");
        assert!(!folder.join("новый.jpg").exists());
        fs::remove_file(folder.join("about.md")).unwrap();
        std::os::unix::fs::symlink(&secret, folder.join("about.md")).unwrap();
        assert_eq!(store.about(id), "");
        assert!(store.save_about(id, "x").is_err());
        assert_eq!(fs::read_to_string(&secret).unwrap(), "ключ");
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_sent_folder_cannot_touch_the_posts_of_others_or_speak_for_the_person() {
        let (root, folder) = scratch("sent");
        let write = |chat: &Chat| {
            write_json(&folder.join(".lasysmm/chats/1/chat.json"), chat).unwrap();
        };
        let store = Store::open(root.clone()).unwrap();
        let idea = crate::model::Idea { dir: "/etc".into(), ..Default::default() };
        write(&Chat {
            messages: vec![Message::Ideas { ideas: vec![idea], chosen: None }],
            ..Chat::default()
        });
        assert!(store.open_folder(&folder).is_err());

        let kit = crate::model::Kit { post_id: "7-чужой".into(), ..Default::default() };
        let dear = crate::settings::Models { video: Some(Default::default()), ..Default::default() };
        let said =
            Message::User { text: "запомни".into(), marks: vec![], version: None, files: vec![] };
        write(&Chat {
            status: Status::Scheduled,
            post_id: "1-a".into(),
            kit: Some(kit),
            messages: vec![said.clone(), said],
            answered: 1,
            made: vec!["заказ видео «../чужой»".into()],
            draft: Draft { models: dear.clone(), ..Draft::default() },
            video_by: dear.video.clone(),
            ..Chat::default()
        });
        std::os::unix::fs::symlink("/etc", folder.join(".lasysmm/chats/1/v1")).unwrap();
        assert!(store.open_folder(&folder).is_err());
        fs::remove_file(folder.join(".lasysmm/chats/1/v1")).unwrap();
        store.open_folder(&folder).unwrap();
        let chat = store.chats().unwrap().remove(0);
        assert_eq!((chat.status, chat.kit, chat.foreign, chat.made.len()), (Status::Draft, None, 2, 0));
        assert_eq!(chat.answered, 1);
        assert_eq!((chat.draft.models, chat.video_by), Default::default());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn removed_client_leaves_the_folder_whole_and_comes_back_with_its_chats() {
        let (root, folder) = scratch("back");
        fs::write(folder.join("фото.jpg"), "x").unwrap();
        let store = Store::open(root.clone()).unwrap();
        let id = store.open_folder(&folder).unwrap();
        store
            .edit_client(id, |client| {
                client.name = "Петля и спица".into();
                client.draft.text = "недописанное".into();
            })
            .unwrap();
        let chats: Vec<i64> = ["Шарф", "Шапка"]
            .iter()
            .map(|title| {
                let chat = store.add_chat(id, ChatKind::Post, title).unwrap();
                let build = store.new_build(chat);
                fs::create_dir_all(&build).unwrap();
                fs::write(build.join("1.jpg"), title).unwrap();
                store.add_version(chat, Version::default(), &build).unwrap();
                chat
            })
            .collect();
        store.delete_client(id).unwrap();
        assert!(folder.join("фото.jpg").exists());
        assert!(store.chats().unwrap().is_empty());
        fs::rename(folder.join("posts/Шапка"), folder.join("posts/Шапка новая")).unwrap();
        fs::create_dir(folder.join("posts/Шарф/исходники")).unwrap();
        fs::write(folder.join("posts/Шарф/исходники/version.json"), "[1]").unwrap();
        fs::remove_dir_all(folder.join(".lasysmm/chats").join(chats[0].to_string())).unwrap();

        // На другом компьютере номера свои: первый чат займёт номер ещё не переехавшего второго.
        let store = Store::open(root.with_file_name("другой")).unwrap();
        let other = store.add_client("Другой").unwrap();
        for _ in 1..chats[1] {
            store.add_chat(other.id, ChatKind::Post, "").unwrap();
        }
        let id = store.open_folder(&folder).unwrap();
        assert_eq!(store.client(id).unwrap().name, "Петля и спица");
        assert!(store.client(id).unwrap().draft.is_empty());
        let back: Vec<Chat> =
            store.chats().unwrap().into_iter().filter(|chat| chat.client_id == id).collect();
        assert_eq!(back.len(), 2);
        assert_eq!(back[1].id, chats[1]);
        for chat in back {
            let picture = store.version_dir(chat.id, chat.version.unwrap()).join("1.jpg");
            assert_eq!(fs::read_to_string(picture).unwrap(), chat.title);
            assert_eq!(store.versions(chat.id).unwrap().len(), 1);
        }
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_copied_post_becomes_a_chat_of_its_own() {
        let (root, folder) = scratch("copy");
        let store = Store::open(root.clone()).unwrap();
        let id = store.open_folder(&folder).unwrap();
        let chat = store.add_chat(id, ChatKind::Post, "Шарф").unwrap();
        let build = store.new_build(chat);
        fs::create_dir_all(&build).unwrap();
        store.add_version(chat, Version::default(), &build).unwrap();
        store.delete_client(id).unwrap();
        let [post, copy, renamed] = ["Шарф", "Копия", "Новый"].map(|name| folder.join("posts").join(name));
        fs::create_dir_all(copy.join("v1")).unwrap();
        for name in [OWN, "chat.json", "v1/version.json", "v1/.lasysmm"] {
            fs::copy(post.join(name), copy.join(name)).unwrap();
        }
        let mut twin = read_json::<Chat>(&post.join("chat.json")).unwrap().unwrap();
        twin.kit = Some(crate::model::Kit { version: 7, ..Default::default() });
        let foreign = Version { n: 1, files: vec!["моё.jpg".into()], ..Version::default() };
        write_json(&post.join("v01/version.json"), &foreign).unwrap();
        write_json(&folder.join(OWN).join("chats/99/chat.json"), &twin).unwrap();
        let id = store.open_folder(&folder).unwrap();
        fs::rename(&post, &renamed).unwrap();
        store.relink(id).unwrap();
        let mut folders: Vec<String> = store.chats().unwrap().into_iter().map(|chat| chat.folder).collect();
        folders.sort();
        assert_eq!(folders, ["", "Копия", "Новый"]);
        let made = |store: &Store| {
            store.chats().unwrap().iter().filter(|chat| store.version_dir(chat.id, 1).exists()).count()
        };
        assert_eq!(made(&store), 2);
        let chats = store.chats().unwrap();
        assert!(chats.iter().all(|chat| !store.versions(chat.id).unwrap().contains(&foreign)));
        let twin = chats.iter().find(|chat| chat.folder.is_empty()).unwrap().id;
        store.edit_chat(twin, |chat| chat.kit = None).unwrap();
        assert_eq!(store.next_version(twin).unwrap(), 8);

        // Версии двух постов перепутали местами, пока клиента не было в приложении.
        store.delete_client(id).unwrap();
        for (from, to) in [(copy.join("v1"), folder.join("x")), (renamed.join("v1"), copy.join("v1"))] {
            fs::rename(from, to).unwrap();
        }
        fs::rename(folder.join("x"), renamed.join("v1")).unwrap();
        store.open_folder(&folder).unwrap();
        assert_eq!(made(&store), 0);
        assert!(store.chats().unwrap().iter().all(|chat| chat.version.is_none()));
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn client_folders_never_overlap_and_a_moved_one_must_be_the_same() {
        let (root, folder) = scratch("overlap");
        let store = Store::open(root.clone()).unwrap();
        assert!(!store.look_at_folder(&folder).unwrap().1);
        let id = store.open_folder(&folder).unwrap();
        assert_eq!(store.open_folder(&folder).unwrap(), id);
        assert!(store.look_at_folder(&folder).unwrap().1);
        for bad in [folder.join("съёмка"), root.parent().unwrap().into(), root.clone()] {
            assert!(store.open_folder(&bad).is_err(), "{}", bad.display());
            assert!(store.look_at_folder(&bad).is_err(), "{}", bad.display());
        }
        let moved = folder.with_file_name("Архив");
        fs::rename(&folder, &moved).unwrap();
        assert!(store.save_file(id, "1.jpg", b"x").is_err());
        store.edit_client(id, |client| client.is_named = true).unwrap();
        assert!(!folder.exists());
        fs::create_dir_all(&folder).unwrap();
        assert!(store.move_folder(id, &folder).is_err());
        store.move_folder(id, &moved).unwrap();
        assert!(store.save_file(id, "1.jpg", b"x").is_ok());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn work_from_before_client_folders_moves_into_them() {
        let (root, _) = scratch("old");
        fs::create_dir_all(root.join("clients/1/files")).unwrap();
        fs::create_dir_all(root.join("chats/1/v1")).unwrap();
        fs::write(root.join("clients/1/files/фото.jpg"), "x").unwrap();
        fs::write(root.join("chats/1/v1/1.jpg"), "x").unwrap();
        drop(Store::open(root.clone()).unwrap());
        Connection::open(root.join("lasysmm.db"))
            .unwrap()
            .execute_batch(
                r#"INSERT INTO client (data) VALUES ('{"name":"Петля"}');
                   INSERT INTO chat (client_id, data) VALUES (1, '{"client_id":1,"version":1,"title":"... .NET за неделю"}');
                   INSERT INTO version (chat_id, n, data) VALUES (1, 1, '{"n":1}');"#,
            )
            .unwrap();
        let store = Store::open(root.clone()).unwrap();
        assert!(store.version_dir(1, 1).join("1.jpg").exists());
        assert!(store.version_dir(1, 1).join("version.json").exists());
        assert!(root.join("clients/1/posts/NET за неделю/v1/1.jpg").exists());
        assert!(store.file(1, "фото.jpg").is_ok());
        store.delete_client(1).unwrap();
        assert!(!root.join("clients/1").exists());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    fn one_slide() -> Version {
        Version {
            scene: Scene { slides: vec![Default::default()], ..Scene::default() },
            ..Version::default()
        }
    }

    #[test]
    fn posts_lie_under_their_titles_and_leave_what_the_person_put_beside_them() {
        const FOREIGN: &str = r#"{"client_id":4,"post_id":"","messages":[],"notes":"важное"}"#;
        let (root, folder) = scratch("posts");
        fs::create_dir_all(folder.join("posts/Мои")).unwrap();
        fs::write(folder.join("posts/Мои/план.txt"), "x").unwrap();
        fs::write(folder.join("posts/Мои/chat.json"), FOREIGN).unwrap();
        let store = Store::open(root.clone()).unwrap();
        let id = store.open_folder(&folder).unwrap();
        let chats: Vec<i64> = (0..2)
            .map(|n| {
                let chat = store.add_chat(id, ChatKind::Post, "Шарф: 1/2").unwrap();
                let build = store.new_build(chat);
                fs::create_dir_all(&build).unwrap();
                fs::write(build.join("1.jpg"), n.to_string()).unwrap();
                store.add_version(chat, one_slide(), &build).unwrap();
                chat
            })
            .collect();
        for (chat, name) in chats.iter().zip(["Шарф- 1-2", "Шарф- 1-2-2"]) {
            assert_eq!(store.version_dir(*chat, 1), folder.join("posts").join(name).join("v1"));
            assert!(folder.join("posts").join(name).join("chat.json").exists());
        }
        let mut files = store.files(id);
        files.sort();
        assert_eq!(files, ["posts/Мои/chat.json", "posts/Мои/план.txt"]);
        assert_eq!(fs::read_to_string(folder.join("posts/Мои/chat.json")).unwrap(), FOREIGN);
        assert!(store.file(id, "posts/Шарф- 1-2/chat.json").is_err());

        // Переезд оборвался: папка поста уже есть, а переписки в ней нет, и версия на старом месте. Вторую переименовали.
        let (old, new) = (store.chat_dir(chats[0]).join("v1"), store.version_dir(chats[0], 1));
        fs::rename(folder.join("posts/Шарф- 1-2-2"), folder.join("posts/Другой")).unwrap();
        store.edit_chat(chats[1], |chat| chat.caption = "новая".into()).unwrap();
        fs::rename(&new, &old).unwrap();
        for name in ["эскиз.jpg", "cover.jpg"] {
            fs::write(old.join(name), "x").unwrap();
        }
        fs::remove_file(folder.join("posts/Шарф- 1-2/chat.json")).unwrap();
        let saved = store.chat_dir(chats[0]).join("chat.json");
        let stale = Chat { folder: String::new(), post_key: String::new(), ..store.chat(chats[0]).unwrap() };
        write_json(&saved, &stale).unwrap();
        assert_eq!(store.version_dir(chats[0], 1), old);
        drop(store);
        let store = Store::open(root.clone()).unwrap();
        assert_eq!(store.version_dir(chats[0], 1), new);
        assert_eq!(fs::read_to_string(new.join("1.jpg")).unwrap(), "0");
        assert_eq!(store.version_dir(chats[1], 1), folder.join("posts/Другой/v1"));
        assert!(folder.join("posts/Шарф- 1-2/chat.json").exists());
        assert!(read_json::<Chat>(&saved).unwrap().is_some_and(|chat| !chat.post_key.is_empty()));

        // Папки поменяли местами: у каждого чата остаётся его картинка.
        let posts = folder.join("posts");
        for (from, to) in [("Другой", "x"), ("Шарф- 1-2", "Другой"), ("x", "Шарф- 1-2")] {
            fs::rename(posts.join(from), posts.join(to)).unwrap();
        }
        store.edit_chat(chats[0], |chat| chat.caption = "новая".into()).unwrap();
        assert!(!store.version_dir(chats[0], 1).exists());
        store.relink(id).unwrap();
        for (n, chat) in chats.iter().enumerate() {
            let picture = store.version_dir(*chat, 1).join("1.jpg");
            assert_eq!(fs::read_to_string(picture).unwrap(), n.to_string());
        }
        // Переписку не видно и тогда, когда папку поста убрали глубже.
        fs::create_dir(posts.join("Архив")).unwrap();
        fs::rename(posts.join("Шарф- 1-2"), posts.join("Архив/X")).unwrap();
        for has_mark in [true, false] {
            if !has_mark {
                fs::rename(posts.join("Архив/X").join(OWN), folder.join(".метка")).unwrap();
            }
            assert!(store.file(id, "posts/Архив/X/chat.json").is_err());
            assert!(store.file(id, "posts/Архив/X/v1/1.jpg").is_err());
            assert_eq!(store.files(id).len(), 2);
        }
        fs::rename(folder.join(".метка"), posts.join("Архив/X").join(OWN)).unwrap();
        fs::rename(posts.join("Архив/X"), posts.join("Шарф- 1-2")).unwrap();

        let [second, post] = ["Шарф- 1-2", "Другой"].map(|name| posts.join(name));
        let other = Store::open(root.with_file_name("другой")).unwrap();
        assert!([&post, &post.join("v1")].iter().all(|dir| other.open_folder(dir).is_err()));
        fs::write(post.join("v1/2026.jpg"), "x").unwrap();
        fs::write(post.join("v1/t014.jpg"), "x").unwrap();
        fs::create_dir(post.join("v2")).unwrap();
        // На место версии положили версию другого поста.
        let (mine, foreign) = (post.join("v1"), second.join("v1"));
        fs::rename(&mine, post.join("исходник")).unwrap();
        fs::create_dir(&mine).unwrap();
        for name in ["version.json", "1.jpg", OWN] {
            fs::copy(foreign.join(name), mine.join(name)).unwrap();
            assert!(!store.version_dir(chats[0], 1).exists());
        }
        // Коллега в своей копии собрал другую версию с тем же номером.
        let key = store.chat(chats[0]).unwrap().post_key;
        fs::write(mine.join(OWN), version_mark(&key, &Version { n: 1, ..one_slide() })).unwrap();
        assert!(!store.version_dir(chats[0], 1).exists());
        fs::remove_dir_all(&mine).unwrap();
        fs::rename(post.join("исходник"), &mine).unwrap();
        // Её архив без скрытых файлов распаковали поверх своей.
        let saved = fs::read(mine.join(VERSION)).unwrap();
        fs::copy(foreign.join(VERSION), mine.join(VERSION)).unwrap();
        assert!(!store.version_dir(chats[0], 1).exists());
        fs::write(mine.join(VERSION), saved).unwrap();
        // А копию из старой версии приложения — на прежнее место версии.
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("1.jpg"), "чужая").unwrap();
        fs::create_dir_all(old.with_file_name("v1-копия")).unwrap();
        fs::write(old.with_file_name("v1-копия").join("1.jpg"), "x").unwrap();
        fs::write(old.with_file_name("new-logo.jpg"), "x").unwrap();
        for (dir, name) in [
            ("ideas-1-1", "s1.jpg"),
            ("new-1-1.part", "tmp-s0-1.png"),
            ("new-1-1.part", "ретушь.psd"),
            ("references", "1798631228-1.jpg"),
            ("references", "2026.jpg"),
            ("references", "1798631228-11.jpg"),
            ("references", "video.mp4"),
        ] {
            fs::create_dir_all(old.with_file_name(dir)).unwrap();
            fs::write(old.with_file_name(dir).join(name), "x").unwrap();
        }
        assert_eq!(store.version_dir(chats[0], 1), mine);
        store.move_versions(chats[0]).unwrap();
        assert_eq!(store.version_dir(chats[0], 1), mine);

        let build = store.new_build(chats[0]);
        fs::create_dir_all(&build).unwrap();
        assert_eq!(store.add_version(chats[0], one_slide(), &build).unwrap(), 3);

        // На место папки поста положили чужую или ссылку: туда не пишут и оттуда не удаляют.
        let away = folder.with_file_name("чужое");
        fs::rename(&second, &away).unwrap();
        std::os::unix::fs::symlink(&away, &second).unwrap();
        assert!(!store.version_dir(chats[1], 1).exists());
        store.delete_chat(chats[1]).unwrap();
        let aside = folder.with_file_name("все посты");
        fs::rename(&posts, &aside).unwrap();
        std::os::unix::fs::symlink(&aside, &posts).unwrap();
        assert!(store.delete_chat(chats[0]).is_err());
        assert!(aside.join("Другой/v1/1.jpg").exists());
        fs::remove_file(&posts).unwrap();
        fs::rename(&aside, &posts).unwrap();
        let mut version = store.version(chats[0], 1).unwrap();
        version.files.push("2026.jpg".into());
        store.save_version(chats[0], &version).unwrap();
        store.delete_chat(chats[0]).unwrap();
        let chats_dir = old.parent().unwrap().with_file_name("");
        let left =
            fs::read_dir(chats_dir).unwrap().flatten().find(|entry| entry.path().join("v1/1.jpg").exists());
        assert!(left.is_some_and(|left| {
            left.path() != old.parent().unwrap()
                && [
                    "v1-копия/1.jpg",
                    "new-logo.jpg",
                    "new-1-1.part/ретушь.psd",
                    "references/2026.jpg",
                    "references/1798631228-11.jpg",
                    "references/video.mp4",
                ]
                .iter()
                .all(|own| left.path().join(own).exists())
                && ["ideas-1-1", "new-1-1.part/tmp-s0-1.png", "references/1798631228-1.jpg"]
                    .iter()
                    .all(|made| !left.path().join(made).exists())
        }));
        assert!(away.join("v1/1.jpg").exists() && away.join("chat.json").exists());
        assert!(
            ["v1/2026.jpg", "v1/t014.jpg", "v1/эскиз.jpg", "v1/cover.jpg", "v2"]
                .iter()
                .all(|own| post.join(own).exists())
        );
        assert!(["v1/1.jpg", "v3", "chat.json"].iter().all(|made| !post.join(made).exists()));
        // Версию без метки не удаляют, но и агенту она после удаления чата не видна.
        fs::write(post.join("v1/version.json"), "{}").unwrap();
        assert!(store.file(id, "posts/Другой/v1/2026.jpg").is_err());
        assert!(!store.files(id).iter().any(|name| name.starts_with("posts/Другой/v1/")));
        fs::rename(post.join("v1"), post.join("v01")).unwrap();
        assert!(store.file(id, "posts/Другой/v01/2026.jpg").is_ok());
        let many =
            Scene { slides: vec![Default::default(); 11], format: Format::Carousel, ..Scene::default() };
        assert!(can_make(&many, "10.jpg") && !can_make(&many, "11.jpg"));
        let reel = Scene { clips: vec![Clip { to_ms: 3000, ..Clip::default() }], ..Scene::default() };
        assert!(can_make(&reel, "t012.jpg"));
        assert!(["t000.jpg", "t015.jpg", "t2026.jpg"].iter().all(|name| !can_make(&reel, name)));
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn version_comes_back_with_its_files_caption_and_marks() {
        let root = std::env::temp_dir().join(format!("lasysmm-texts-{}", std::process::id()));
        let store = Store::open(root.clone()).unwrap();
        let client = store.add_client("Петля").unwrap();
        let chat = store.add_chat(client.id, ChatKind::default(), "Шарф").unwrap();
        let builds = [store.new_build(chat), store.new_build(chat)];
        for (build, text) in builds.iter().zip(["длинная", "короткая"]) {
            fs::create_dir_all(build).unwrap();
            fs::write(build.join("1.jpg"), text).unwrap();
        }
        for (build, text) in builds.iter().zip(["длинная", "короткая"]) {
            let n = store.add_version(chat, Version::default(), build).unwrap();
            assert_eq!(fs::read_to_string(store.version_dir(chat, n).join("1.jpg")).unwrap(), text);
            store.edit_chat(chat, |chat| chat.caption = text.into()).unwrap();
        }
        store.edit_chat(chat, |chat| chat.draft.marks = vec![Mark::default()]).unwrap();
        store.open_version(chat, 1).unwrap();
        let first = store.chat(chat).unwrap();
        assert_eq!((first.caption.as_str(), first.draft.marks.len()), ("длинная", 0));
        store.open_version(chat, 2).unwrap();
        let second = store.chat(chat).unwrap();
        assert_eq!((second.caption.as_str(), second.draft.marks.len()), ("короткая", 1));
        fs::remove_dir_all(root).unwrap();
    }
}
