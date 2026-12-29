use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use crate::meta::MetaError;
use crate::store::{Account, Kind, Post};
use crate::{Server, now};

const LATE: i64 = 3600;
const RETRIES: [i64; 3] = [60, 300, 900];
const MAX_WAITS: u32 = 120;

fn seconds(name: &str, default: u64) -> Duration {
    Duration::from_secs(std::env::var(name).ok().and_then(|text| text.parse().ok()).unwrap_or(default))
}

pub async fn run(server: Arc<Server>) {
    let mut timer = tokio::time::interval(seconds("TICK_SECONDS", 30));
    loop {
        timer.tick().await;
        if let Err(error) = tick(&server).await {
            tracing::error!(error = format!("{error:#}"), "очередь не прочиталась");
        }
    }
}

async fn tick(server: &Arc<Server>) -> Result<()> {
    for post in server.store.due(now())? {
        if !server.store.claim(&post)? {
            continue;
        }
        let server = server.clone();
        tokio::spawn(async move {
            if let Err(error) = release(&server, &post).await {
                tracing::error!(error = format!("{error:#}"), post = post.id, "итог не записался");
            }
        });
    }
    for post in server.store.waiting_comments()? {
        comment(server, &post).await?;
    }
    Ok(())
}

async fn release(server: &Server, post: &Post) -> Result<()> {
    if now() - post.due_at > LATE && post.attempts == 0 && post.container.is_empty() {
        return server.store.failed(&post.id, "late", "Сервер был выключен, время прошло");
    }
    let Some(account) = server.store.account(&post.account)? else {
        return server.store.failed(&post.id, "login", &MetaError::Login.text());
    };
    match publish(server, &account, post).await? {
        Ok(media) => {
            let link =
                if media.is_empty() { String::new() } else { server.meta.link(&account, &media).await };
            finish(server, post, &media, &link).await?;
            tracing::info!(post = post.id, media, "пост вышел");
        }
        Err(MetaError::Later(error)) if (post.attempts as usize) < RETRIES.len() => {
            let wait = RETRIES[post.attempts as usize].min(seconds("RETRY_SECONDS", 900).as_secs() as i64);
            server.store.later(&post.id, now() + wait, &error)?;
        }
        Err(error) => {
            tracing::warn!(post = post.id, ?error, "пост не вышел");
            let reason = if error == MetaError::Login { "login" } else { "other" };
            server.store.failed(&post.id, reason, &error.text())?;
        }
    }
    Ok(())
}

async fn finish(server: &Server, post: &Post, media: &str, link: &str) -> Result<()> {
    server.store.published(&post.id, media, link)?;
    // Инстаграм уже забрал файлы себе, открытая ссылка на них больше не нужна.
    let _ = tokio::fs::remove_dir_all(server.media.join(&post.folder)).await;
    Ok(())
}

/// Номер контейнера записан раньше публикации: по нему видно, вышел ли пост, если ответ потерялся.
async fn publish(server: &Server, account: &Account, post: &Post) -> Result<Result<String, MetaError>> {
    let mut ready = String::new();
    if !post.container.is_empty() {
        match server.meta.status(account, &post.container).await {
            Ok(status) if status == "PUBLISHED" => {
                return Ok(Ok(find(server, account, post).await?));
            }
            Ok(status) if status == "FINISHED" || status == "IN_PROGRESS" => ready = post.container.clone(),
            Ok(_) => {}
            Err(error) => return Ok(Err(error)),
        }
    }
    if ready.is_empty() {
        ready = match prepare(server, account, post).await {
            Ok(container) => container,
            Err(error) => return Ok(Err(error)),
        };
        server.store.set_container(&post.id, &ready)?;
    }
    if let Err(error) = wait(server, account, &ready).await {
        return Ok(Err(error));
    }
    Ok(server.meta.publish(account, &ready).await)
}

/// Похожих постов может быть несколько. Комментарий под чужим хуже, чем никакого, поэтому берём только единственный.
async fn find(server: &Server, account: &Account, post: &Post) -> Result<String> {
    let mut unknown = Vec::new();
    for media in server.meta.same_caption(account, &post.caption).await {
        if !server.store.is_known_media(&media)? {
            unknown.push(media);
        }
    }
    Ok(if unknown.len() == 1 { unknown.remove(0) } else { String::new() })
}

/// Прошлая попытка могла удаться, хотя ответ потерялся. Тогда заменить или снять пост уже нельзя.
pub async fn is_out(server: &Server, id: &str) -> Result<Result<bool, MetaError>> {
    let Some(post) = server.store.post(id)?.filter(|post| !post.container.is_empty()) else {
        return Ok(Ok(false));
    };
    if post.status == "published" {
        return Ok(Ok(true));
    }
    let Some(account) = server.store.account(&post.account)? else { return Ok(Ok(false)) };
    match server.meta.status(&account, &post.container).await {
        Ok(status) if status == "PUBLISHED" => {
            let media = find(server, &account, &post).await?;
            let link =
                if media.is_empty() { String::new() } else { server.meta.link(&account, &media).await };
            finish(server, &post, &media, &link).await?;
            Ok(Ok(true))
        }
        // Старый контейнер Инстаграм забывает, это не ошибка связи.
        Ok(_) | Err(MetaError::Refused(_)) => Ok(Ok(false)),
        Err(error) => Ok(Err(error)),
    }
}

async fn prepare(server: &Server, account: &Account, post: &Post) -> Result<String, MetaError> {
    let url = |name: &String| format!("{}/media/{}/{name}", server.public_url, post.folder);
    let source = |name: &String| if name.ends_with(".mp4") { "video_url" } else { "image_url" };
    if post.kind == Kind::Carousel {
        let mut children = Vec::new();
        for name in &post.files {
            let link = url(name);
            let mut fields = vec![(source(name), link.as_str()), ("is_carousel_item", "true")];
            if name.ends_with(".mp4") {
                fields.push(("media_type", "VIDEO"));
            }
            let child = server.meta.container(account, &fields).await?;
            wait(server, account, &child).await?;
            children.push(child);
        }
        return server
            .meta
            .container(
                account,
                &[("media_type", "CAROUSEL"), ("children", &children.join(",")), ("caption", &post.caption)],
            )
            .await;
    }
    let Some(name) = post.files.first() else {
        return Err(MetaError::Refused("У поста пропал файл".into()));
    };
    let link = url(name);
    let mut fields = vec![(source(name), link.as_str())];
    match post.kind {
        Kind::Story => fields.push(("media_type", "STORIES")),
        Kind::Reel => fields.extend([("media_type", "REELS"), ("caption", post.caption.as_str())]),
        _ => fields.push(("caption", &post.caption)),
    }
    server.meta.container(account, &fields).await
}

async fn wait(server: &Server, account: &Account, container: &str) -> Result<(), MetaError> {
    for _ in 0..MAX_WAITS {
        match server.meta.status(account, container).await?.as_str() {
            "FINISHED" | "PUBLISHED" => return Ok(()),
            "ERROR" | "EXPIRED" => {
                return Err(MetaError::Refused("Инстаграм не смог обработать файл".into()));
            }
            _ => tokio::time::sleep(seconds("WAIT_SECONDS", 5)).await,
        }
    }
    Err(MetaError::Later("Инстаграм слишком долго обрабатывает файл".into()))
}

/// Сначала смотрим, не появился ли комментарий: прошлый ответ мог потеряться.
async fn comment(server: &Server, post: &Post) -> Result<()> {
    if post.media.is_empty() {
        return server.store.commented(
            &post.id,
            "failed",
            "other",
            "Инстаграм не вернул номер поста, оставьте комментарий сами",
        );
    }
    let Some(account) = server.store.account(&post.account)? else {
        return server.store.commented(&post.id, "failed", "login", &MetaError::Login.text());
    };
    let outcome = match server.meta.has_comment(&account, &post.media, &post.comment).await {
        Ok(true) => Ok(()),
        Ok(false) => server.meta.comment(&account, &post.media, &post.comment).await,
        Err(error) => Err(error),
    };
    match outcome {
        Ok(()) => server.store.commented(&post.id, "done", "", ""),
        // Комментарий ещё ждёт, очередь вернётся к нему сама.
        Err(MetaError::Later(_)) if now() - post.due_at < LATE => Ok(()),
        Err(error) => {
            let reason = if error == MetaError::Login { "login" } else { "other" };
            server.store.commented(
                &post.id,
                "failed",
                reason,
                &format!("Первый комментарий не оставился: {}", error.text()),
            )
        }
    }
}
