use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::RUNTIME;
use crate::model::{Message, Scene, Version};
use crate::store::Store;
use crate::{reel, render};

/// Собирает файлы поста в `dir`: одна дорога и для агента, и для правки руками.
pub(crate) async fn build(store: Arc<Store>, client_id: i64, scene: Scene, dir: PathBuf) -> Result<Scene> {
    if let Some(problem) = scene.misfit() {
        bail!("{problem}");
    }
    if scene.is_video() {
        return reel::build(scene, dir, move |name| store.file(client_id, name)).await;
    }
    spawn_blocking(move || {
        render::build(&scene, &dir, &|name| store.file(client_id, name))?;
        Ok(scene)
    })
    .await?
}

/// То же для окна: у него своего tokio нет.
pub fn assemble(store: Arc<Store>, client_id: i64, scene: Scene, dir: PathBuf) -> JoinHandle<Result<Scene>> {
    RUNTIME.spawn(build(store, client_id, scene, dir))
}

/// Кладёт собранную правку поверх версии `from` и отдаёт номер получившейся.
///
/// Правки подряд ложатся в одну версию. Версия агента и утверждённая в расписание не меняются никогда.
pub fn commit(store: &Store, chat_id: i64, from: u32, scene: Scene, dir: &Path) -> Result<u32> {
    let chat = store.chat(chat_id)?;
    if chat.busy {
        bail!("агент работает над постом");
    }
    if chat.version != Some(from) {
        bail!("на экране уже другая версия");
    }
    let note = String::from(if scene.is_video() {
        "ролик поправлен"
    } else {
        "кадр поправлен"
    });
    // Чужие слова после правки или утверждение закрывают версию: дальше новая.
    let is_open = chat.messages.len() > chat.foreign
        && matches!(chat.messages.last(), Some(Message::Version { n, by_hand: true, .. }) if *n == from)
        && [&chat.kit, &chat.sent].into_iter().flatten().all(|kit| kit.version != from);
    if is_open && store.replace_version(chat_id, from, scene.clone(), dir)? {
        return Ok(from);
    }
    let version = Version { parent: Some(from), note: note.clone(), scene, ..Version::default() };
    let n = store.add_version(chat_id, version, dir)?;
    store.edit_chat(chat_id, |chat| chat.messages.push(Message::Version { n, note, by_hand: true }))?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::model::{ChatKind, Kit, Slide};

    #[test]
    fn hand_edits_never_touch_what_the_agent_made_or_what_is_scheduled() {
        let root = std::env::temp_dir().join(format!("lasysmm-hand-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = Store::open(root.clone()).unwrap();
        let client = store.add_client("Петля").unwrap();
        let chat = store.add_chat(client.id, ChatKind::Post, "Шарф").unwrap();
        let scene = |shade| Scene { slides: vec![Slide { shade, ..Slide::default() }], ..Scene::default() };
        let built = |picture: &str| {
            let dir = store.new_build(chat);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("1.jpg"), picture).unwrap();
            dir
        };
        let agent = Version { scene: scene(0.0), ..Version::default() };
        let first = store.add_version(chat, agent, &built("агент")).unwrap();
        let read = |n| fs::read_to_string(store.version_dir(chat, n).join("1.jpg")).unwrap();

        let second = commit(&store, chat, first, scene(0.1), &built("раз")).unwrap();
        fs::write(store.version_dir(chat, second).join("моё.txt"), "x").unwrap();
        assert_eq!(commit(&store, chat, second, scene(0.2), &built("два")).unwrap(), second);
        assert_eq!((read(first).as_str(), read(second).as_str()), ("агент", "два"));
        assert_eq!(store.version(chat, second).unwrap().scene, scene(0.2));
        assert!(store.version_dir(chat, second).join("моё.txt").is_file());

        let kit = Kit { version: second, ..Kit::default() };
        store.edit_chat(chat, |chat| chat.kit = Some(kit)).unwrap();
        let third = commit(&store, chat, second, scene(0.3), &built("три")).unwrap();
        assert!(third > second);
        assert_eq!(read(second), "два");
        assert!(commit(&store, chat, second, scene(0.4), &built("старое")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
