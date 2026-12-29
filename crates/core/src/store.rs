use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use tokio::sync::watch;

use crate::model::{Chat, ChatKind, Client, Fix, Layer, Message, Status, Version};

const NEW: &str = "new-";
const COLORS: [u32; 6] = [0x2f5d8a, 0xa5561a, 0x7a4a9e, 0x1c7467, 0x9a3b5c, 0x5b6b1f];

pub struct Store {
    /// Держится, пока приложение открыто: вторая копия испортила бы работу первой.
    _lock: fs::File,
    root: PathBuf,
    db: Mutex<Connection>,
    changed: watch::Sender<u64>,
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
             );",
        )?;
        let store = Self { _lock: lock, root, db: Mutex::new(db), changed: watch::Sender::new(0) };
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
        let count = self.clients()?.len();
        let mut client =
            Client { name: name.into(), color: COLORS[count % COLORS.len()], ..Client::default() };
        {
            let db = self.db();
            db.execute("INSERT INTO client (data) VALUES (?1)", [serde_json::to_string(&client)?])?;
            client.id = db.last_insert_rowid();
        }
        fs::create_dir_all(self.files_dir(client.id))?;
        self.touch();
        Ok(client)
    }

    pub fn edit_client<T>(&self, id: i64, edit: impl FnOnce(&mut Client) -> T) -> Result<T> {
        let result = {
            let db = self.db();
            let mut client: Client =
                one(&db, "SELECT data FROM client WHERE id = ?1", [id])?.context("клиента нет")?;
            let result = edit(&mut client);
            db.execute(
                "UPDATE client SET data = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&client)?],
            )?;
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
            db.execute(
                "INSERT INTO chat (client_id, data) VALUES (?1, ?2)",
                params![client_id, serde_json::to_string(&chat)?],
            )?;
            db.last_insert_rowid()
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
            db.execute(
                "UPDATE chat SET data = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&chat)?],
            )?;
            result
        };
        self.touch();
        Ok(result)
    }

    pub fn say(&self, chat_id: i64, message: Message) -> Result<()> {
        self.edit_chat(chat_id, |chat| chat.messages.push(message))
    }

    /// Пост, который ещё может выйти, без ведома человека не пропадает.
    pub fn may_delete(chats: &[Chat]) -> Result<()> {
        if let Some(chat) = chats.iter().find(|chat| chat.status == Status::Scheduled) {
            bail!("сначала уберите «{}» из расписания", chat.title);
        }
        if let Some(chat) = chats.iter().find(|chat| chat.sent.is_some()) {
            bail!("сервер публикации ещё не ответил, принял ли он «{}»", chat.title);
        }
        Ok(())
    }

    pub fn delete_chat(&self, id: i64) -> Result<()> {
        self.delete(&[self.chat(id)?], None)
    }

    pub fn delete_client(&self, id: i64) -> Result<()> {
        let chats: Vec<Chat> = self.chats()?.into_iter().filter(|chat| chat.client_id == id).collect();
        self.delete(&chats, Some(id))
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
        for chat in chats {
            let _ = fs::remove_dir_all(self.chat_dir(chat.id));
        }
        if let Some(client) = client {
            let _ = fs::remove_dir_all(self.client_dir(client));
        }
        self.touch();
        Ok(())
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
        let n = {
            let db = self.db();
            let n = next_version(&db, chat_id)?;
            let dir = self.version_dir(chat_id, n);
            let _ = fs::remove_dir_all(&dir);
            fs::rename(build, &dir)?;
            db.execute(
                "INSERT INTO version (chat_id, n, data) VALUES (?1, ?2, ?3)",
                params![chat_id, n, serde_json::to_string(&Version { n, ..version })?],
            )?;
            n
        };
        self.edit_chat(chat_id, |chat| chat.version = Some(n))?;
        Ok(n)
    }

    pub fn open_version(&self, chat_id: i64, n: u32) -> Result<()> {
        self.keep_texts(chat_id)?;
        let version = self.version(chat_id, n)?;
        self.edit_chat(chat_id, |chat| {
            chat.show_version(n);
            if let Some((caption, comment)) = version.texts {
                chat.caption = caption;
                chat.comment = comment;
            }
        })
    }

    fn keep_texts(&self, chat_id: i64) -> Result<()> {
        let chat = self.chat(chat_id)?;
        let Some(n) = chat.version else { return Ok(()) };
        let mut version = self.version(chat_id, n)?;
        version.texts = Some((chat.caption, chat.comment));
        self.db().execute(
            "UPDATE version SET data = ?3 WHERE chat_id = ?1 AND n = ?2",
            params![chat_id, n, serde_json::to_string(&version)?],
        )?;
        Ok(())
    }

    pub fn client_dir(&self, id: i64) -> PathBuf {
        self.root.join("clients").join(id.to_string())
    }

    pub fn files_dir(&self, client_id: i64) -> PathBuf {
        self.client_dir(client_id).join("files")
    }

    pub fn chat_dir(&self, id: i64) -> PathBuf {
        self.root.join("chats").join(id.to_string())
    }

    pub fn version_dir(&self, chat_id: i64, n: u32) -> PathBuf {
        self.chat_dir(chat_id).join(format!("v{n}"))
    }

    pub fn references_dir(&self, chat_id: i64) -> PathBuf {
        self.chat_dir(chat_id).join("references")
    }

    pub fn layers(&self, chat_id: i64, n: u32) -> Vec<Layer> {
        fs::read(self.version_dir(chat_id, n).join("layers.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn about(&self, client_id: i64) -> String {
        fs::read_to_string(self.client_dir(client_id).join("about.md")).unwrap_or_default()
    }

    pub fn save_about(&self, client_id: i64, text: &str) -> Result<()> {
        write_whole(&self.client_dir(client_id).join("about.md"), text.as_bytes())?;
        self.touch();
        Ok(())
    }

    pub fn shared(&self) -> String {
        fs::read_to_string(self.root.join("shared.md")).unwrap_or_default()
    }

    pub fn save_shared(&self, text: &str) -> Result<()> {
        write_whole(&self.root.join("shared.md"), text.as_bytes())?;
        self.touch();
        Ok(())
    }

    /// Копирует файл человека в материалы клиента, имя не повторяется.
    pub fn import_file(&self, client_id: i64, source: &Path) -> Result<String> {
        let name = source.file_name().context("у файла нет имени")?.to_string_lossy().into_owned();
        let name = self.free_name(client_id, &name, None)?;
        fs::copy(source, self.files_dir(client_id).join(&name))?;
        Ok(name)
    }

    pub fn save_file(&self, client_id: i64, name: &str, bytes: &[u8]) -> Result<String> {
        let name = self.free_name(client_id, name, Some(bytes))?;
        write_whole(&self.files_dir(client_id).join(&name), bytes)?;
        Ok(name)
    }

    /// Тот же снимок второй раз ложится на своё место, а не рядом.
    fn free_name(&self, client_id: i64, name: &str, bytes: Option<&[u8]>) -> Result<String> {
        let dir = self.files_dir(client_id);
        fs::create_dir_all(&dir)?;
        let clean: String = name
            .chars()
            .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':') { '-' } else { c })
            .collect();
        let clean = clean.trim_start_matches('.').to_owned();
        let path = Path::new(&clean);
        let stem = path.file_stem().map_or("файл".into(), |s| s.to_string_lossy());
        let ext =
            path.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy().to_lowercase()));
        for i in 1.. {
            let candidate = if i == 1 { format!("{stem}{ext}") } else { format!("{stem}-{i}{ext}") };
            let path = dir.join(&candidate);
            if !path.exists() || bytes.is_some_and(|bytes| fs::read(&path).is_ok_and(|old| old == bytes)) {
                return Ok(candidate);
            }
        }
        unreachable!()
    }

    /// Имя файла приходит от модели, поэтому наружу из папки клиента дороги нет.
    pub fn file(&self, client_id: i64, name: &str) -> Result<PathBuf> {
        let dir = self.files_dir(client_id);
        let path = dir.join(name);
        let is_plain = Path::new(name).components().count() == 1
            && Path::new(name).file_name().is_some_and(|plain| plain == name);
        if !is_plain || !path.is_file() || path.canonicalize()?.parent() != Some(&dir.canonicalize()?) {
            bail!("файла «{name}» нет в материалах клиента");
        }
        Ok(path)
    }

    /// Кадр ролика для списков, лежит отдельно от материалов.
    pub fn poster(&self, client_id: i64, name: &str) -> PathBuf {
        self.client_dir(client_id).join("posters").join(format!("{name}.jpg"))
    }

    pub fn files(&self, client_id: i64) -> Vec<String> {
        let mut files: Vec<(std::time::SystemTime, String)> = fs::read_dir(self.files_dir(client_id))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let modified = entry.metadata().ok().filter(fs::Metadata::is_file)?.modified().ok()?;
                Some((modified, entry.file_name().to_string_lossy().into_owned()))
            })
            .collect();
        files.sort_by(|a, b| b.cmp(a));
        files.into_iter().map(|(_, name)| name).collect()
    }

    /// Недоделанные сборки прошлого запуска.
    fn sweep(&self) {
        let chats = fs::read_dir(self.root.join("chats")).into_iter().flatten().flatten();
        for entry in chats.flat_map(|chat| fs::read_dir(chat.path()).into_iter().flatten().flatten()) {
            if entry.file_name().to_string_lossy().starts_with(NEW) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    fn mark_interrupted(&self) -> Result<()> {
        for chat in self.chats()?.into_iter().filter(|chat| chat.busy) {
            self.edit_chat(chat.id, |chat| {
                chat.busy = false;
                chat.messages
                    .push(Message::Failure {
                        text: "Прервано: приложение закрыли".into(), fix: Fix::Resume
                    });
            })?;
        }
        Ok(())
    }
}

/// Запись через временный файл: обрыв посередине не оставит половину документа.
pub fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    fs::write(&part, bytes)?;
    fs::rename(&part, path)?;
    Ok(())
}

fn next_version(db: &Connection, chat_id: i64) -> Result<u32> {
    let last: Option<u32> =
        db.query_row("SELECT max(n) FROM version WHERE chat_id = ?1", [chat_id], |row| row.get(0))?;
    Ok(last.unwrap_or(0) + 1)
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
    use crate::model::Mark;

    #[test]
    fn model_cannot_name_a_file_outside_the_client_folder() {
        let root = std::env::temp_dir().join(format!("lasysmm-store-{}", std::process::id()));
        let store = Store::open(root.clone()).unwrap();
        let client = store.add_client("Петля").unwrap();
        let name = store.save_file(client.id, "../../фото.jpg", b"x").unwrap();
        assert!(store.file(client.id, &name).is_ok());
        for bad in ["../../../lasysmm.db", "/etc/passwd", "..", "", "a/../b"] {
            assert!(store.file(client.id, bad).is_err(), "{bad}");
        }
        fs::remove_dir_all(root).unwrap();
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
