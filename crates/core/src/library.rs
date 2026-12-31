use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use anyhow::{Result, bail};

use crate::store::{Store, write_whole};
use crate::{media, render};

const POSTER: u32 = 412;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Picture,
    Video,
    Sound,
    /// Его читают, а не показывают.
    Document,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub kind: Kind,
    pub about: String,
    pub modified: SystemTime,
}

pub fn kind(name: &str) -> Option<Kind> {
    let ext = Path::new(name).extension()?.to_str()?.to_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jfif" | "png" | "webp" => Some(Kind::Picture),
        "mp4" | "mov" | "m4v" | "webm" | "mkv" | "avi" | "3gp" | "mts" | "m2ts" | "mpg" | "mpeg" | "wmv"
        | "ogv" => Some(Kind::Video),
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "flac" | "aif" | "aiff" | "wma" | "amr"
        | "mka" | "weba" => Some(Kind::Sound),
        "pdf" | "docx" | "txt" | "md" | "csv" | "tsv" | "json" | "html" | "htm" => Some(Kind::Document),
        _ => None,
    }
}

/// Сделанное агентом и приложенное в чат, новые сверху.
pub fn assets(store: &Store, client_id: i64) -> Vec<Asset> {
    let notes = store.notes(client_id);
    let files = store.materials(client_id).into_iter();
    files
        .filter_map(|(modified, name)| {
            let about = notes.get(&name).cloned().unwrap_or_default();
            Some(Asset { kind: kind(&name)?, name, about, modified })
        })
        .collect()
}

const ENDINGS: [&str; 49] = [
    "иями", "ьми", "ями", "ами", "ого", "его", "ому", "ему", "ыми", "ими", "иях", "ией", "ая", "яя", "ое",
    "ее", "ые", "ие", "ый", "ий", "ой", "ей", "ую", "юю", "ою", "ею", "ом", "ем", "ым", "им", "ам", "ям",
    "ах", "ях", "ых", "их", "ов", "ев", "ья", "ью", "а", "я", "о", "е", "ы", "и", "у", "ю", "s",
];

/// Основы слова: окончание с виду не отличить от конца корня, поэтому их несколько.
/// Рядом та же основа без беглой гласной: «лёд» и «льду», «шапок» и «шапка».
fn stems(word: &str) -> Vec<(String, String)> {
    let cut = ENDINGS.iter().filter_map(|end| word.strip_suffix(end)).filter(|stem| stem.chars().count() > 1);
    std::iter::once(word)
        .chain(cut)
        .map(|stem| {
            let full: Vec<char> = stem.chars().filter(|c| !matches!(c, 'ь' | 'ъ' | 'й')).collect();
            let mut bare = full.clone();
            if let [.., 'е' | 'о', last] = full[..]
                && !"аеиоуыэюя".contains(last)
            {
                bare.remove(full.len() - 2);
            }
            (full.into_iter().collect(), bare.into_iter().collect())
        })
        .collect()
}

fn is_same_word(a: &[(String, String)], b: &[(String, String)]) -> bool {
    a.iter().any(|(full, bare)| b.iter().any(|(other, thin)| full == other || full == thin || bare == other))
}

/// Каждое слово запроса есть в пути или в описании. Окончания не мешают: «синего шарфа» найдёт «синий шарф».
pub fn is_match(query: &str, name: &str, about: &str) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    let plain = |text: &str| text.to_lowercase().replace('ё', "е");
    let text = plain(&format!("{name} {about}"));
    let words: Vec<_> =
        text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(stems).collect();
    let query = plain(query);
    let mut asked = query.split(|c: char| c.is_whitespace() || c == ',').filter(|word| !word.is_empty());
    asked.all(|asked| {
        let asked_stems = stems(asked);
        text.contains(asked) || words.iter().any(|word| is_same_word(&asked_stems, word))
    })
}

/// Строка списка файлов для модели.
pub fn line(name: &str, notes: &BTreeMap<String, String>) -> String {
    match notes.get(name) {
        Some(about) => format!("{name} — {about}"),
        None => name.into(),
    }
}

/// Описания вида `[[путь: что на файле]]`, которые модель дописала к обычному ответу. Человек их не видит.
pub fn split_notes(text: &str) -> (String, Vec<(&str, &str)>) {
    let mut notes = Vec::new();
    let mut said = Vec::new();
    for line in text.lines() {
        let (mut kept, mut rest, before) = (String::new(), line, notes.len());
        while let Some((start, (inside, end))) =
            rest.split_once("[[").and_then(|(start, rest)| Some((start, rest.split_once("]]")?)))
        {
            kept.push_str(start);
            match inside.split_once(": ") {
                Some(note) => notes.push(note),
                None => kept.push_str(&format!("[[{inside}]]")),
            }
            rest = end;
        }
        if notes.len() == before {
            said.push(line.to_owned());
            continue;
        }
        kept.push_str(rest);
        if !kept.trim().is_empty() {
            said.push(kept.trim_end().to_owned());
        }
    }
    (said.join("\n").trim().to_owned(), notes)
}

/// Миниатюра снимка или ролика. Сетка из полных снимков не поместилась бы в память.
pub fn make_poster(store: &Store, client_id: i64, name: &str) -> Result<()> {
    let (file, poster) = (store.file(client_id, name)?, store.poster(client_id, name));
    let modified = file.metadata()?.modified()?;
    // Папку могли прислать: под именем миниатюры бывает картинка на гигабайты.
    let is_small = |path: &Path| {
        image::image_dimensions(path).is_ok_and(|(width, height)| width <= POSTER * 2 && height <= POSTER * 2)
    };
    if poster.metadata().and_then(|info| info.modified()).is_ok_and(|made| made == modified)
        && is_small(&poster)
    {
        return Ok(());
    }
    let picture = match kind(name) {
        Some(Kind::Picture) => render::open(&file)?,
        Some(Kind::Video) => media::still(&file, media::probe(&file)?.duration_ms / 5, 640)?,
        _ => bail!("у такого файла нет кадра"),
    };
    let small = picture.thumbnail(POSTER * 2, POSTER).into_rgb8();
    write_whole(&poster, &render::jpeg(&small, 85)?)?;
    // Замена бывает и старше прежнего снимка, поэтому время сверяется точно.
    fs::File::options().write(true).open(&poster)?.set_modified(modified)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{is_match, split_notes};

    #[test]
    fn notes_at_the_end_of_an_answer_are_not_shown() {
        let (said, notes) =
            split_notes("На фото шарф.\n\n[[files/1.jpg: синий шарф: крупно]]\n[[не заметка]]");
        assert_eq!(said, "На фото шарф.\n\n[[не заметка]]");
        assert_eq!(notes, [("files/1.jpg", "синий шарф: крупно")]);

        let (said, notes) = split_notes("Готово. [[files/1.mp4: узор]] [[files/2.jpg: шарф]]\nЧто дальше?");
        assert_eq!(said, "Готово.\nЧто дальше?");
        assert_eq!(notes, [("files/1.mp4", "узор"), ("files/2.jpg", "шарф")]);
    }

    #[test]
    fn words_are_found_in_any_form_but_all_of_them() {
        let (name, about) = ("files/kadr-2.jpg", "Синий шарф крупной вязки на снегу");
        for query in ["шарф", "синего шарфа", "шарф, снег", "kadr", "СНЕГ", "вязка", ""]
        {
            assert!(is_match(query, name, about), "{query}");
        }
        for query in ["шапка", "синяя шапка", "гитара"] {
            assert!(!is_match(query, name, about), "{query}");
        }
        for (query, about) in [
            ("лёд", "коньки на льду"),
            ("льда", "тонкий лёд"),
            ("пса", "белый пёс"),
            ("дети", "семья с детьми"),
            ("лошади", "поле с лошадьми"),
            ("шапка", "пять шапок"),
            ("день", "три дня"),
            ("альбом", "страница альбома"),
            ("горы", "снег в горах"),
            ("окна", "вид из окон"),
        ] {
            assert!(is_match(query, "files/1.jpg", about), "{query}: {about}");
        }
        for (query, about) in [("горы", "ночной город"), ("бег", "древний бог"), ("кот", "синий кит")]
        {
            assert!(!is_match(query, "files/1.jpg", about), "{query}: {about}");
        }
    }
}
