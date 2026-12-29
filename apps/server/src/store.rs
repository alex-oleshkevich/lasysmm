use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
pub struct Account {
    pub id: String,
    pub username: String,
    pub picture: String,
    #[serde(skip)]
    pub token: String,
    pub can_publish: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Kit {
    pub rev: String,
    pub account: String,
    pub kind: Kind,
    #[serde(default)]
    pub caption: String,
    #[serde(default)]
    pub comment: String,
    pub due_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Post,
    Carousel,
    Story,
    Reel,
}

#[derive(Clone, Debug, Serialize)]
pub struct Post {
    pub id: String,
    pub rev: String,
    pub account: String,
    #[serde(skip)]
    pub kind: Kind,
    #[serde(skip)]
    pub caption: String,
    #[serde(skip)]
    pub comment: String,
    pub due_at: i64,
    pub status: String,
    #[serde(skip)]
    pub folder: String,
    #[serde(skip)]
    pub files: Vec<String>,
    #[serde(skip)]
    pub container: String,
    #[serde(skip)]
    pub media: String,
    pub link: String,
    /// none, waiting, done, failed
    pub comment_status: String,
    pub error: String,
    /// login, late, other
    pub reason: String,
    #[serde(skip)]
    pub attempts: i64,
}

const POST: &str = "id, account, kind, caption, comment, due_at, status, folder, files, container, \
                    media, link, comment_status, error, reason, attempts, rev";

fn post(row: &Row) -> rusqlite::Result<Post> {
    let kind: String = row.get(2)?;
    let files: String = row.get(8)?;
    Ok(Post {
        id: row.get(0)?,
        account: row.get(1)?,
        kind: match kind.as_str() {
            "carousel" => Kind::Carousel,
            "story" => Kind::Story,
            "reel" => Kind::Reel,
            _ => Kind::Post,
        },
        caption: row.get(3)?,
        comment: row.get(4)?,
        due_at: row.get(5)?,
        status: row.get(6)?,
        folder: row.get(7)?,
        files: files.split('\n').filter(|name| !name.is_empty()).map(str::to_owned).collect(),
        container: row.get(9)?,
        media: row.get(10)?,
        link: row.get(11)?,
        comment_status: row.get(12)?,
        error: row.get(13)?,
        reason: row.get(14)?,
        attempts: row.get(15)?,
        rev: row.get(16)?,
    })
}

pub struct Store(Mutex<Connection>);

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        // Внутри ключи страниц. Журналам WAL SQLite даёт те же права, что у самой базы.
        fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS account (
                 id TEXT PRIMARY KEY, username TEXT NOT NULL, picture TEXT NOT NULL,
                 token TEXT NOT NULL, can_publish INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS login (
                 state TEXT PRIMARY KEY, can_publish INTEGER NOT NULL, made_at INTEGER NOT NULL,
                 is_used INTEGER NOT NULL DEFAULT 0, accounts TEXT NOT NULL DEFAULT '',
                 error TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE IF NOT EXISTS post (
                 id TEXT PRIMARY KEY, account TEXT NOT NULL, kind TEXT NOT NULL,
                 caption TEXT NOT NULL, comment TEXT NOT NULL, due_at INTEGER NOT NULL,
                 status TEXT NOT NULL, folder TEXT NOT NULL, files TEXT NOT NULL,
                 container TEXT NOT NULL DEFAULT '', media TEXT NOT NULL DEFAULT '',
                 link TEXT NOT NULL DEFAULT '', comment_status TEXT NOT NULL,
                 error TEXT NOT NULL DEFAULT '', reason TEXT NOT NULL DEFAULT '',
                 attempts INTEGER NOT NULL DEFAULT 0, next_try INTEGER NOT NULL DEFAULT 0,
                 rev TEXT NOT NULL
             );
             UPDATE post SET status = 'scheduled' WHERE status = 'publishing';",
        )?;
        Ok(Self(Mutex::new(db)))
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn add_login(&self, state: &str, can_publish: bool, now: i64) -> Result<()> {
        let db = self.db();
        db.execute("DELETE FROM login WHERE made_at < ?1", [now - 86_400])?;
        db.execute(
            "INSERT INTO login (state, can_publish, made_at) VALUES (?1, ?2, ?3)",
            params![state, can_publish, now],
        )?;
        Ok(())
    }

    /// Одноразово: второй приход с тем же state не пройдёт.
    pub fn use_login(&self, state: &str, now: i64) -> Result<Option<bool>> {
        Ok(self
            .db()
            .query_row(
                "UPDATE login SET is_used = 1 WHERE state = ?1 AND is_used = 0 AND made_at > ?2
                 RETURNING can_publish",
                params![state, now - 900],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn finish_login(&self, state: &str, accounts: &[Account], error: &str) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for account in accounts {
            // Вход для разведки не отбирает уже выданное право публиковать.
            tx.execute(
                "INSERT INTO account (id, username, picture, token, can_publish) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (id) DO UPDATE SET username = ?2, picture = ?3, token = ?4,
                     can_publish = max(can_publish, ?5)",
                params![account.id, account.username, account.picture, account.token, account.can_publish],
            )?;
        }
        let ids: Vec<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
        tx.execute(
            "UPDATE login SET accounts = ?2, error = ?3 WHERE state = ?1",
            params![state, ids.join("\n"), error],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn login_result(&self, state: &str) -> Result<Option<(Vec<Account>, String)>> {
        let found: Option<(String, String)> = self
            .db()
            .query_row("SELECT accounts, error FROM login WHERE state = ?1", [state], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((ids, error)) = found else { return Ok(None) };
        let accounts = self.accounts()?;
        let accounts =
            accounts.into_iter().filter(|account| ids.split('\n').any(|id| id == account.id)).collect();
        Ok(Some((accounts, error)))
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let db = self.db();
        let mut statement =
            db.prepare("SELECT id, username, picture, token, can_publish FROM account ORDER BY username")?;
        let rows = statement.query_map([], |row| {
            Ok(Account {
                id: row.get(0)?,
                username: row.get(1)?,
                picture: row.get(2)?,
                token: row.get(3)?,
                can_publish: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn account(&self, id: &str) -> Result<Option<Account>> {
        Ok(self.accounts()?.into_iter().find(|account| account.id == id))
    }

    pub fn is_known_media(&self, media: &str) -> Result<bool> {
        Ok(self
            .db()
            .query_row("SELECT count(*) FROM post WHERE media = ?1", [media], |row| row.get::<_, i64>(0))?
            > 0)
    }

    /// Возвращает папку прежних файлов, если пост заменили. `None` — пост уже выходит или вышел.
    pub fn put_post(&self, id: &str, kit: &Kit, folder: &str, files: &[String]) -> Result<Option<String>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let old: Option<(String, String)> = tx
            .query_row("SELECT status, folder FROM post WHERE id = ?1", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        if old.as_ref().is_some_and(|(status, _)| matches!(status.as_str(), "publishing" | "published")) {
            return Ok(None);
        }
        let kind = match kit.kind {
            Kind::Post => "post",
            Kind::Carousel => "carousel",
            Kind::Story => "story",
            Kind::Reel => "reel",
        };
        let comment_status = if kit.comment.trim().is_empty() { "none" } else { "waiting" };
        tx.execute(
            "INSERT OR REPLACE INTO post (id, account, kind, caption, comment, due_at, status, folder, files, comment_status, rev)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'scheduled', ?7, ?8, ?9, ?10)",
            params![id, kit.account, kind, kit.caption, kit.comment, kit.due_at, folder, files.join("\n"), comment_status, kit.rev],
        )?;
        tx.commit()?;
        Ok(Some(old.map(|(_, folder)| folder).unwrap_or_default()))
    }

    pub fn posts(&self) -> Result<Vec<Post>> {
        let db = self.db();
        let mut statement = db.prepare(&format!("SELECT {POST} FROM post ORDER BY due_at"))?;
        let rows = statement.query_map([], post)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn post(&self, id: &str) -> Result<Option<Post>> {
        let sql = format!("SELECT {POST} FROM post WHERE id = ?1");
        Ok(self.db().query_row(&sql, [id], post).optional()?)
    }

    pub fn move_post(&self, id: &str, due_at: i64) -> Result<bool> {
        Ok(self.db().execute(
            "UPDATE post SET due_at = ?2, status = 'scheduled', attempts = 0, next_try = 0, error = '', reason = ''
             WHERE id = ?1 AND status IN ('scheduled', 'failed')",
            params![id, due_at],
        )? == 1)
    }

    pub fn delete_post(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .db()
            .query_row(
                "DELETE FROM post WHERE id = ?1 AND status IN ('scheduled', 'failed') RETURNING folder",
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn due(&self, now: i64) -> Result<Vec<Post>> {
        let db = self.db();
        let mut statement = db.prepare(&format!(
            "SELECT {POST} FROM post WHERE status = 'scheduled' AND due_at <= ?1 AND next_try <= ?1 ORDER BY due_at"
        ))?;
        let rows = statement.query_map([now], post)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Пока читалась очередь, пост могли перенести или снять, поэтому время проверяется ещё раз.
    pub fn claim(&self, post: &Post) -> Result<bool> {
        Ok(self.db().execute(
            "UPDATE post SET status = 'publishing' WHERE id = ?1 AND status = 'scheduled' AND due_at = ?2 AND folder = ?3",
            params![post.id, post.due_at, post.folder],
        )? == 1)
    }

    pub fn set_container(&self, id: &str, container: &str) -> Result<()> {
        self.db().execute("UPDATE post SET container = ?2 WHERE id = ?1", params![id, container])?;
        Ok(())
    }

    pub fn published(&self, id: &str, media: &str, link: &str) -> Result<()> {
        self.db().execute(
            "UPDATE post SET status = 'published', media = ?2, link = ?3, error = '', reason = '' WHERE id = ?1",
            params![id, media, link],
        )?;
        Ok(())
    }

    pub fn later(&self, id: &str, next_try: i64, error: &str) -> Result<()> {
        self.db().execute(
            "UPDATE post SET status = 'scheduled', attempts = attempts + 1, next_try = ?2, error = ?3 WHERE id = ?1",
            params![id, next_try, error],
        )?;
        Ok(())
    }

    pub fn failed(&self, id: &str, reason: &str, error: &str) -> Result<()> {
        self.db().execute(
            "UPDATE post SET status = 'failed', reason = ?2, error = ?3 WHERE id = ?1",
            params![id, reason, error],
        )?;
        Ok(())
    }

    pub fn commented(&self, id: &str, status: &str, reason: &str, error: &str) -> Result<()> {
        self.db().execute(
            "UPDATE post SET comment_status = ?2, reason = ?3, error = ?4 WHERE id = ?1",
            params![id, status, reason, error],
        )?;
        Ok(())
    }

    /// «Повторить»: пост выходит сейчас, а у вышедшего повторяется только комментарий.
    pub fn retry(&self, id: &str, now: i64) -> Result<bool> {
        let db = self.db();
        let posts = db.execute(
            "UPDATE post SET status = 'scheduled', due_at = ?2, attempts = 0, next_try = 0, error = '', reason = ''
             WHERE id = ?1 AND status = 'failed'",
            params![id, now],
        )?;
        let comments = db.execute(
            "UPDATE post SET comment_status = 'waiting', error = '', reason = ''
             WHERE id = ?1 AND status = 'published' AND comment_status = 'failed'",
            [id],
        )?;
        Ok(posts + comments == 1)
    }

    pub fn waiting_comments(&self) -> Result<Vec<Post>> {
        let db = self.db();
        let mut statement = db.prepare(&format!(
            "SELECT {POST} FROM post WHERE status = 'published' AND comment_status = 'waiting'"
        ))?;
        let rows = statement.query_map([], post)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
