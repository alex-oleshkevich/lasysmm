use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;

use crate::store::{Store, write_whole};
use crate::{media, render};

const POSTER: u32 = 412;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Picture,
    Video,
    Sound,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub kind: Kind,
    pub about: String,
}

pub fn kind(name: &str) -> Option<Kind> {
    let ext = Path::new(name).extension()?.to_str()?.to_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" => Some(Kind::Picture),
        "mp4" | "mov" | "m4v" | "webm" | "mkv" => Some(Kind::Video),
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "flac" => Some(Kind::Sound),
        _ => None,
    }
}

/// Сделанное агентом и приложенное в чат, новые сверху.
pub fn assets(store: &Store, client_id: i64) -> Vec<Asset> {
    let notes = store.notes(client_id);
    let files = store.files(client_id).into_iter().filter(|name| name.starts_with("files/"));
    files
        .filter_map(|name| {
            let about = notes.get(&name).cloned().unwrap_or_default();
            Some(Asset { kind: kind(&name)?, name, about })
        })
        .collect()
}

/// Каждое слово запроса есть в пути или в описании. Окончания не мешают: «синего шарфа» найдёт «синий шарф».
pub fn is_match(query: &str, name: &str, about: &str) -> bool {
    let plain = |text: &str| text.to_lowercase().replace('ё', "е");
    let text = plain(&format!("{name} {about}"));
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
    plain(query).split_whitespace().all(|asked| {
        text.contains(asked)
            || words.iter().any(|word| {
                let same = word.chars().zip(asked.chars()).take_while(|(a, b)| a == b).count();
                same >= 3 && word.chars().count() - same <= 3 && asked.chars().count() - same <= 3
            })
    })
}

/// Строка списка файлов для модели.
pub fn line(name: &str, notes: &BTreeMap<String, String>) -> String {
    match notes.get(name) {
        Some(about) => format!("{name} — {about}"),
        None => name.into(),
    }
}

/// Миниатюра снимка или ролика. Сетка из полных снимков не поместилась бы в память.
pub fn make_poster(store: &Store, client_id: i64, name: &str) -> Result<()> {
    let (file, poster) = (store.file(client_id, name)?, store.poster(client_id, name));
    let changed = |path: &Path| path.metadata().and_then(|info| info.modified()).ok();
    if changed(&poster).is_some_and(|made| changed(&file).is_some_and(|file| file <= made)) {
        return Ok(());
    }
    let picture = match kind(name) {
        Some(Kind::Picture) => render::open(&file)?,
        Some(Kind::Video) => media::still(&file, media::probe(&file)?.duration_ms / 5, 640)?,
        _ => return Ok(()),
    };
    let small = picture.thumbnail(POSTER * 2, POSTER).into_rgb8();
    write_whole(&poster, &render::jpeg(&small, 85)?)
}

#[cfg(test)]
mod tests {
    use super::is_match;

    #[test]
    fn words_are_found_in_any_form_but_all_of_them() {
        let (name, about) = ("files/kadr-2.jpg", "Синий шарф крупной вязки на снегу");
        for query in ["шарф", "синего шарфа", "kadr", "СНЕГ", "вязка", ""] {
            assert!(is_match(query, name, about), "{query}");
        }
        for query in ["шапка", "синяя шапка", "гитара"] {
            assert!(!is_match(query, name, about), "{query}");
        }
    }
}
