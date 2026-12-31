CREATE TABLE user (
    id TEXT PRIMARY KEY,
    key_hash TEXT NOT NULL UNIQUE,
    made_at INTEGER NOT NULL,
    seen_at INTEGER NOT NULL,
    -- Когда сервер последний раз работал для этого человека: очередь идёт по людям, а не по постам.
    served_at INTEGER NOT NULL DEFAULT 0,
    bytes INTEGER NOT NULL DEFAULT 0
);

-- Занятое место считают триггеры: складывать все файлы на каждый запрос дорого.
CREATE TABLE space (bytes INTEGER NOT NULL);
INSERT INTO space VALUES (0);

CREATE TABLE login (
    state TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    can_publish INTEGER NOT NULL,
    port INTEGER NOT NULL,
    challenge TEXT NOT NULL,
    app_state TEXT NOT NULL,
    made_at INTEGER NOT NULL,
    is_used INTEGER NOT NULL DEFAULT 0,
    code_hash TEXT UNIQUE,
    accounts TEXT NOT NULL DEFAULT ''
);

CREATE TABLE account (
    user_id TEXT NOT NULL,
    id TEXT NOT NULL,
    username TEXT NOT NULL,
    picture TEXT NOT NULL,
    token TEXT NOT NULL,
    can_publish INTEGER NOT NULL,
    PRIMARY KEY (user_id, id)
);

CREATE TABLE upload (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    size INTEGER NOT NULL,
    r2_id TEXT NOT NULL,
    is_done INTEGER NOT NULL DEFAULT 0,
    post_id TEXT,
    is_trash INTEGER NOT NULL DEFAULT 0,
    made_at INTEGER NOT NULL
);
CREATE INDEX upload_user ON upload (user_id, post_id);
CREATE INDEX upload_trash ON upload (is_trash) WHERE is_trash = 1;

CREATE TRIGGER upload_in AFTER INSERT ON upload BEGIN
    UPDATE space SET bytes = bytes + new.size;
    UPDATE user SET bytes = bytes + new.size WHERE id = new.user_id;
END;
CREATE TRIGGER upload_out AFTER DELETE ON upload BEGIN
    UPDATE space SET bytes = bytes - old.size;
    UPDATE user SET bytes = bytes - old.size WHERE id = old.user_id;
END;

CREATE TABLE part (
    upload_id TEXT NOT NULL,
    n INTEGER NOT NULL,
    etag TEXT NOT NULL,
    PRIMARY KEY (upload_id, n)
);

-- status: scheduled, published, failed, unknown. unknown: команда ушла в Инстаграм, а вышел ли пост, не узнать.
CREATE TABLE post (
    user_id TEXT NOT NULL,
    id TEXT NOT NULL,
    rev TEXT NOT NULL,
    account TEXT NOT NULL,
    kind TEXT NOT NULL,
    caption TEXT NOT NULL,
    comment TEXT NOT NULL,
    due_at INTEGER NOT NULL,
    files TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'scheduled',
    comment_status TEXT NOT NULL,
    error TEXT NOT NULL DEFAULT '',
    reason TEXT NOT NULL DEFAULT '',
    link TEXT NOT NULL DEFAULT '',
    media TEXT NOT NULL DEFAULT '',
    children TEXT NOT NULL DEFAULT '[]',
    container TEXT NOT NULL DEFAULT '',
    container_at INTEGER NOT NULL DEFAULT 0,
    -- Не ноль: команда «опубликовать» могла дойти, новый контейнер запрещён.
    sent_at INTEGER NOT NULL DEFAULT 0,
    sends INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    -- Когда посту снова нужна работа. NULL: не нужна.
    wakes_at INTEGER,
    claim TEXT NOT NULL DEFAULT '',
    claim_until INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, id)
);
CREATE INDEX post_wakes ON post (wakes_at) WHERE wakes_at IS NOT NULL;
CREATE INDEX post_media ON post (account, media);
