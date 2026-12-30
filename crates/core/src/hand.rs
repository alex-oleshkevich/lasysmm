use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
pub use tokio::task::AbortHandle;
use tokio::task::{JoinHandle, spawn_blocking};

use crate::RUNTIME;
use crate::model::{Mark, Message, Scene, Version};
use crate::render::Ready;
use crate::store::Store;
use crate::{cut, reel, render};

/// Собирает файлы поста в `dir`: одна дорога и для агента, и для правки руками.
pub(crate) async fn build(store: Arc<Store>, client_id: i64, scene: Scene, dir: PathBuf) -> Result<Scene> {
    build_over(store, client_id, scene, dir, Vec::new(), Vec::new(), false).await
}

async fn build_over(
    store: Arc<Store>,
    client_id: i64,
    mut scene: Scene,
    dir: PathBuf,
    order: Vec<Option<usize>>,
    ready: Vec<Ready>,
    is_by_hand: bool,
) -> Result<Scene> {
    scene.part_ids();
    if let Some(problem) = scene.misfit() {
        bail!("{problem}");
    }
    if scene.is_video() {
        return reel::build(scene, dir, move |name| store.file(client_id, name), is_by_hand).await;
    }
    spawn_blocking(move || {
        render::build_over(&scene, &dir, &|name| store.file(client_id, name), &order, &ready)?;
        Ok(scene)
    })
    .await?
}

/// То же для окна: у него своего tokio нет. Кадры, не менявшиеся с версии `from`, берутся из неё.
pub fn assemble(
    store: Arc<Store>,
    client_id: i64,
    (chat_id, from): (i64, u32),
    scene: Scene,
    order: Vec<Option<usize>>,
    dir: PathBuf,
) -> JoinHandle<Result<Scene>> {
    let mut versions = store.versions(chat_id).unwrap_or_default();
    // Сначала `from`, потом остальные от новых к старым.
    versions.reverse();
    versions.sort_by_key(|version| version.n != from);
    let ready = versions.into_iter().map(|mut version| {
        version.scene.part_ids();
        let (dir, layers) = (store.version_dir(chat_id, version.n), store.layers(chat_id, version.n));
        Ready { dir, scene: version.scene, layers }
    });
    let ready = ready.collect();
    RUNTIME.spawn(build_over(store, client_id, scene, dir, order, ready, true))
}

/// Кладёт собранную правку поверх версии `from`; отдаёт номер получившейся и метки убранных кадров.
///
/// Правки подряд ложатся в одну версию. Версия агента и утверждённая в расписание не меняются никогда.
pub fn commit(
    store: &Store,
    chat_id: i64,
    from: u32,
    scene: Scene,
    dir: &Path,
    shift: Option<&Shift>,
) -> Result<(u32, Vec<Mark>)> {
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
    let before = store.version(chat_id, from)?;
    // Чужие слова после правки или утверждение закрывают версию: дальше новая.
    let is_open = chat.messages.len() > chat.foreign
        && matches!(chat.messages.last(), Some(Message::Version { n, by_hand: true, .. }) if *n == from)
        && !before.is_approved
        && [&chat.kit, &chat.sent].into_iter().flatten().all(|kit| kit.version != from);
    let parent = if is_open { before.parent } else { Some(from) };
    let after = scene.clone();
    let version = Version { parent, note: note.clone(), scene, ..Version::default() };
    let n = store.add_version(chat_id, version, dir)?;
    // Версия, чей кадр или фото уходит, остаётся: из неё отмена берёт готовую картинку.
    let is_loss = before.scene.slides.len() > after.slides.len()
        || before
            .scene
            .slides
            .iter()
            .any(|old| old.image.is_some() && !after.slides.iter().any(|new| new.image == old.image))
        // Версия, чей кусок ушёл вместе с файлом, тоже остаётся.
        || before.scene.clips.iter().any(|old| !after.clips.iter().any(|new| new.file == old.file));
    // Сначала новая, потом прежняя: при обрыве останутся обе.
    let is_replaced = is_open && !is_loss && store.drop_version(chat_id, from)?;
    let mut gone = Vec::new();
    store.edit_chat(chat_id, |chat| {
        gone = shift.map_or_else(Vec::new, |shift| shift.apply(&mut chat.draft.marks));
        // Метки на времени едут вместе с кусками.
        if before.scene.clips != after.clips {
            for mark in &mut chat.draft.marks {
                let (old, new) = (&before.scene.clips, &after.clips);
                match (mark.at_ms, mark.to_ms) {
                    (Some(at), Some(to)) => {
                        let (at, to) = cut::span(old, new, at, to);
                        (mark.at_ms, mark.to_ms) = (Some(at), Some(to));
                    }
                    _ => mark.at_ms = mark.at_ms.map(|ms| cut::moment(old, new, ms)),
                }
            }
        }
        if is_replaced {
            chat.messages.pop();
        }
        chat.messages.push(Message::Version { n, note, by_hand: true });
    })?;
    Ok((n, gone))
}

/// Перестановка кадров карусели: её знает только само действие, по двум одинаковым копиям её не угадать.
#[derive(Clone, Default)]
pub struct Shift {
    /// Куда переехал каждый кадр; `None` — его убрали.
    pub moves: Vec<Option<usize>>,
    /// Метки, которые надо вернуть: с номерами кадров после перестановки.
    pub restore: Vec<Mark>,
}

impl Shift {
    /// Обратная перестановка для отмены; `count` — сколько кадров стало после этой.
    pub fn back(&self, count: usize) -> Self {
        let mut moves = vec![None; count];
        for (from, to) in self.moves.iter().enumerate() {
            if let Some(slot) = to.and_then(|to| moves.get_mut(to)) {
                *slot = Some(from);
            }
        }
        Shift { moves, restore: Vec::new() }
    }

    /// Переносит метки и отдаёт те, чьих кадров больше нет.
    fn apply(&self, marks: &mut Vec<Mark>) -> Vec<Mark> {
        let mut gone = Vec::new();
        marks.retain_mut(|mark| {
            let Some(slide) = mark.slide else { return true };
            match self.moves.get(slide as usize).copied().flatten() {
                Some(to) => mark.slide = Some(to as u32),
                None => {
                    gone.push(mark.clone());
                    return false;
                }
            }
            true
        });
        marks.extend(self.restore.iter().cloned());
        gone
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::model::{ChatKind, Slide};

    #[test]
    fn moved_slides_keep_their_pictures() {
        let root = std::env::temp_dir().join(format!("lasysmm-ready-{}", std::process::id()));
        let (old, new) = (root.join("old"), root.join("new"));
        fs::create_dir_all(&old).unwrap();
        for name in ["1.jpg", "s1.jpg", "2.jpg", "s2.jpg"] {
            fs::write(old.join(name), name).unwrap();
        }
        // Исходного фото уже нет: переставленный кадр берётся из прежней сборки.
        let slide = |name: &str| Slide { image: Some(name.into()), ..Slide::default() };
        let scene = Scene { slides: vec![slide("a"), slide("b")], ..Scene::default() };
        let ready = Ready { dir: old, scene: scene.clone(), layers: Vec::new() };
        let swapped = Scene { slides: vec![slide("b"), slide("a")], ..scene };
        render::build_over(&swapped, &new, &|_| bail!("нет файла"), &[], &[ready]).unwrap();
        assert_eq!(fs::read_to_string(new.join("1.jpg")).unwrap(), "2.jpg");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn marks_follow_their_slides() {
        let mark = |slide| Mark { slide: Some(slide), ..Mark::default() };
        let slides = |marks: &[Mark]| marks.iter().filter_map(|mark| mark.slide).collect::<Vec<_>>();
        // Из копий [A, A'] убрали первую: метка копии остаётся.
        let remove = Shift { moves: vec![None, Some(0), Some(1)], restore: Vec::new() };
        let mut marks = vec![mark(0), mark(1)];
        let gone = remove.apply(&mut marks);
        assert_eq!((slides(&marks), slides(&gone)), (vec![0], vec![0]));
        // Отмена возвращает и кадр, и его метку.
        let mut back = remove.back(2);
        assert_eq!(back.moves, [Some(1), Some(2)]);
        back.restore = gone;
        assert!(back.apply(&mut marks).is_empty());
        assert_eq!(slides(&marks), [1, 0]);
    }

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

        let has = |n| store.version(chat, n).is_ok();
        let second = commit(&store, chat, first, scene(0.1), &built("раз"), None).unwrap().0;
        let third = commit(&store, chat, second, scene(0.2), &built("два"), None).unwrap().0;
        assert!(!has(second));
        assert_eq!((read(first).as_str(), read(third).as_str()), ("агент", "два"));
        assert_eq!(store.version(chat, third).unwrap().parent, Some(first));

        fs::write(store.version_dir(chat, third).join("1.jpg"), "ретушь человека").unwrap();
        let fourth = commit(&store, chat, third, scene(0.3), &built("три"), None).unwrap().0;
        assert_eq!(read(third), "ретушь человека");

        store.keep_forever(chat, fourth).unwrap();
        let fifth = commit(&store, chat, fourth, scene(0.4), &built("четыре"), None).unwrap().0;
        assert!(fifth > fourth);
        assert_eq!(read(fourth), "три");
        assert!(commit(&store, chat, fourth, scene(0.5), &built("старое"), None).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
