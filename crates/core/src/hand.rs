use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::RUNTIME;
use crate::model::{Mark, Message, Scene, Slide, Version};
use crate::store::Store;
use crate::{reel, render};

/// Собирает файлы поста в `dir`: одна дорога и для агента, и для правки руками.
pub(crate) async fn build(
    store: Arc<Store>,
    client_id: i64,
    mut scene: Scene,
    dir: PathBuf,
) -> Result<Scene> {
    scene.part_ids();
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
    // Сначала новая, потом прежняя: при обрыве останутся обе.
    let is_replaced = is_open && store.drop_version(chat_id, from)?;
    let moves = slide_moves(&before.scene.slides, &after.slides);
    store.edit_chat(chat_id, |chat| {
        move_marks(&mut chat.draft.marks, &moves);
        if is_replaced {
            chat.messages.pop();
        }
        chat.messages.push(Message::Version { n, note, by_hand: true });
    })?;
    Ok(n)
}

/// Куда переехал каждый кадр прежней сборки; `None` — его удалили.
fn slide_moves(old: &[Slide], new: &[Slide]) -> Vec<Option<usize>> {
    let same: [fn(&Slide, &Slide) -> bool; 2] = [
        |a, b| a == b,
        |a, b| {
            a.image == b.image && a.texts.iter().map(|text| &text.id).eq(b.texts.iter().map(|text| &text.id))
        },
    ];
    let mut moves = vec![None; old.len()];
    let mut taken = vec![false; new.len()];
    for same in same {
        for (i, slide) in old.iter().enumerate() {
            if moves[i].is_some() {
                continue;
            }
            let found =
                (0..new.len()).filter(|j| !taken[*j] && same(slide, &new[*j])).min_by_key(|j| j.abs_diff(i));
            if let Some(j) = found {
                (moves[i], taken[j]) = (Some(j), true);
            }
        }
    }
    // Кадр поправили на месте: число кадров то же.
    if old.len() == new.len() {
        for (i, to) in moves.iter_mut().enumerate() {
            if to.is_none() && !taken[i] {
                (*to, taken[i]) = (Some(i), true);
            }
        }
    }
    moves
}

fn move_marks(marks: &mut Vec<Mark>, moves: &[Option<usize>]) {
    marks.retain_mut(|mark| {
        let Some(slide) = mark.slide else { return true };
        let to = moves.get(slide as usize).copied().flatten();
        mark.slide = to.map(|to| to as u32);
        to.is_some()
    });
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::model::ChatKind;

    #[test]
    fn marks_follow_their_slides() {
        let slide = |name: &str| Slide { image: Some(name.into()), ..Slide::default() };
        let (a, b, c) = (slide("a"), slide("b"), slide("c"));
        let old = [a.clone(), b.clone(), c.clone()];
        assert_eq!(slide_moves(&old, &[a.clone(), c.clone()]), [Some(0), None, Some(1)]);
        let copied = [a.clone(), a.clone(), b.clone(), c.clone()];
        assert_eq!(slide_moves(&old, &copied), [Some(0), Some(2), Some(3)]);
        assert_eq!(slide_moves(&old, &[a, slide("other"), c]), [Some(0), Some(1), Some(2)]);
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
        let second = commit(&store, chat, first, scene(0.1), &built("раз")).unwrap();
        let third = commit(&store, chat, second, scene(0.2), &built("два")).unwrap();
        assert!(!has(second));
        assert_eq!((read(first).as_str(), read(third).as_str()), ("агент", "два"));
        assert_eq!(store.version(chat, third).unwrap().parent, Some(first));

        fs::write(store.version_dir(chat, third).join("1.jpg"), "ретушь человека").unwrap();
        let fourth = commit(&store, chat, third, scene(0.3), &built("три")).unwrap();
        assert_eq!(read(third), "ретушь человека");

        store.keep_forever(chat, fourth).unwrap();
        let fifth = commit(&store, chat, fourth, scene(0.4), &built("четыре")).unwrap();
        assert!(fifth > fourth);
        assert_eq!(read(fourth), "три");
        assert!(commit(&store, chat, fourth, scene(0.5), &built("старое")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
