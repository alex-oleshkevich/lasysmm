use crate::model::{Clip, Format, Layer, Part, Scene, Slide, Subtitle, Text};
use crate::{cut, render};

pub const MOVED: &str = "Кусок переставлен";

/// Меньше кадра: столько куски теряют и прибавляют, когда склейки встают в такт.
const BLINK: u64 = 34;

/// Место в посте. Номера — той версии, к которой место относится.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Photo(usize),
    Text(usize, Layer),
    /// Кадр карусели целиком, на ленте.
    Slide(usize),
    Clip(usize),
    Line(usize),
    /// Вид всех субтитров сразу.
    Lines,
    Music,
    /// Подпись или первый комментарий.
    Words(Part),
}

/// Одно отличие новой версии. Нет `from` — появилось, нет `to` — исчезло.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub from: Option<Place>,
    pub to: Option<Place>,
    pub what: &'static str,
}

fn change(from: Option<Place>, to: Option<Place>, what: &'static str) -> Change {
    Change { from, to, what }
}

/// Кому из прежних соответствует каждый новый. Сначала ищутся самые похожие.
fn pairs<T>(old: &[T], new: &[T], same: &[fn(&T, &T) -> bool]) -> Vec<Option<usize>> {
    let mut found = vec![None; new.len()];
    let mut taken = vec![false; old.len()];
    for same in same {
        for (j, item) in new.iter().enumerate().filter(|(j, _)| found[*j].is_none()).collect::<Vec<_>>() {
            found[j] = (0..old.len()).find(|i| !taken[*i] && same(&old[*i], item));
            if let Some(i) = found[j] {
                taken[i] = true;
            }
        }
    }
    found
}

/// Кого переставили: все, кто не вошёл в самую длинную цепочку с прежним порядком.
fn moved(pairs: &[Option<usize>]) -> Vec<usize> {
    let mut best: Vec<Vec<usize>> = Vec::new();
    for (j, old) in pairs.iter().enumerate().filter(|(_, old)| old.is_some()) {
        let before = best.iter().filter(|chain| chain.last().is_some_and(|last| pairs[*last] < *old));
        let mut chain = before.max_by_key(|chain| chain.len()).cloned().unwrap_or_default();
        chain.push(j);
        best.push(chain);
    }
    let kept = best.into_iter().max_by_key(Vec::len).unwrap_or_default();
    (0..pairs.len()).filter(|j| pairs[*j].is_some() && !kept.contains(j)).collect()
}

fn gone(pairs: &[Option<usize>], count: usize) -> impl Iterator<Item = usize> {
    (0..count).filter(|i| !pairs.contains(&Some(*i)))
}

fn clip_pairs(old: &[Clip], new: &[Clip]) -> Vec<Option<usize>> {
    pairs(
        old,
        new,
        &[
            |a, b| Clip { id: b.id, ..a.clone() } == *b,
            |a, b| a.file == b.file && a.from_ms < b.to_ms && b.from_ms < a.to_ms,
        ],
    )
}

/// Даёт кускам новой сборки номера прежних: по ним дорожки узнают, что куда переехало.
pub fn follow(old: &Scene, new: &mut Scene) -> Vec<Option<usize>> {
    let mut old = old.clone();
    old.part_ids();
    let pairs = clip_pairs(&old.clips, &new.clips);
    for (clip, from) in new.clips.iter_mut().zip(&pairs) {
        clip.id = from.map_or(0, |i| old.clips[i].id);
    }
    // Номера убранных кусков новым не достаются: иначе метки поехали бы за чужим.
    let mut last = old.clips.iter().map(|clip| clip.id).max().unwrap_or(0);
    for clip in new.clips.iter_mut().filter(|clip| clip.id == 0) {
        last = last.saturating_add(1);
        clip.id = last;
    }
    pairs
}

/// Чем новая версия отличается от прежней. Из поста в ролик и обратно сравнивать нечего.
pub fn changes(old: &Scene, new: &Scene) -> Vec<Change> {
    if old.is_video() != new.is_video() {
        return Vec::new();
    }
    let (mut old, mut new) = (old.clone(), new.clone());
    old.part_ids();
    new.part_ids();
    if new.is_video() { reel(&old, &new) } else { slides(&old, &new) }
}

fn slides(old: &Scene, new: &Scene) -> Vec<Change> {
    let mut pairs = pairs(
        &old.slides,
        &new.slides,
        &[
            |a, b| a == b,
            |a, b| a.image.is_some() && a.image == b.image,
            |a, b| !a.texts.is_empty() && a.texts == b.texts,
        ],
    );
    // Остались непохожие: на том же месте тот же кадр с новым фото.
    for j in 0..pairs.len() {
        if pairs[j].is_none() && j < old.slides.len() && !pairs.contains(&Some(j)) {
            pairs[j] = Some(j);
        }
    }
    let mut found = Vec::new();
    for j in moved(&pairs) {
        found.push(change(pairs[j].map(Place::Slide), Some(Place::Slide(j)), "Кадр переставлен"));
    }
    for (j, slide) in new.slides.iter().enumerate() {
        match pairs[j] {
            Some(i) => inside((i, &old.slides[i], old.format), (j, slide, new.format), &mut found),
            None => found.push(change(None, Some(Place::Slide(j)), "Новый кадр")),
        }
    }
    found.extend(gone(&pairs, old.slides.len()).map(|i| change(Some(Place::Slide(i)), None, "Кадр убран")));
    found
}

fn inside(old: (usize, &Slide, Format), new: (usize, &Slide, Format), found: &mut Vec<Change>) {
    let ((i, a, was), (j, b, now)) = (old, new);
    let photo = if a.image != b.image {
        Some("Новое фото")
    } else if (a.focus_x, a.focus_y, a.zoom) != (b.focus_x, b.focus_y, b.zoom) {
        Some("Кадр сдвинут")
    } else if a.shade != b.shade {
        Some(if b.shade > a.shade { "Фото темнее" } else { "Фото светлее" })
    } else {
        (a.image.is_none() && a.background != b.background).then_some("Новый фон")
    };
    found.extend(photo.map(|what| change(Some(Place::Photo(i)), Some(Place::Photo(j)), what)));

    let seen = |slide: &Slide| -> Vec<Text> {
        slide.texts.iter().filter(|text| !text.text.trim().is_empty()).cloned().collect()
    };
    let (a, b) = (seen(a), seen(b));
    let at = |slide: usize, text: &Text, format| {
        let layer = render::place(text, format, &mut String::new());
        Some(Place::Text(slide, Layer { slide: slide as u32, ..layer }))
    };
    let pairs = pairs(&a, &b, &[|a, b| a.id == b.id, |a, b| a.text == b.text]);
    for (text, from) in b.iter().zip(&pairs) {
        let Some(from) = from.map(|i| &a[i]) else {
            found.push(change(None, at(j, text, now), "Новый текст"));
            continue;
        };
        let what = if from.text != text.text {
            "Другие слова"
        } else if from.size != text.size {
            if text.size > from.size { "Текст крупнее" } else { "Текст мельче" }
        } else if (from.x, from.y, from.width) != (text.x, text.y, text.width) {
            "Текст на новом месте"
        } else if (Text { id: text.id.clone(), ..from.clone() }) != *text {
            "Текст выглядит иначе"
        } else {
            continue;
        };
        found.push(change(at(i, from, was), at(j, text, now), what));
    }
    found.extend(gone(&pairs, a.len()).map(|n| change(at(i, &a[n], was), None, "Текст убран")));
}

fn reel(old: &Scene, new: &Scene) -> Vec<Change> {
    let clips = clip_pairs(&old.clips, &new.clips);
    let moved = moved(&clips);
    let mut found = Vec::new();
    for (j, clip) in new.clips.iter().enumerate() {
        let Some(i) = clips[j] else {
            found.push(change(None, Some(Place::Clip(j)), "Новый кусок"));
            continue;
        };
        let was = &old.clips[i];
        let is_near = was.from_ms.abs_diff(clip.from_ms) < BLINK && was.to_ms.abs_diff(clip.to_ms) < BLINK;
        let same = Clip { id: clip.id, from_ms: clip.from_ms, to_ms: clip.to_ms, ..was.clone() };
        let what = if moved.contains(&j) {
            MOVED
        } else if was.length_ms().abs_diff(clip.length_ms()) >= BLINK {
            if clip.length_ms() < was.length_ms() {
                "Кусок короче"
            } else {
                "Кусок длиннее"
            }
        } else if !is_near || same != *clip {
            "Кусок поправлен"
        } else {
            continue;
        };
        found.push(change(Some(Place::Clip(i)), Some(Place::Clip(j)), what));
    }
    found.extend(gone(&clips, old.clips.len()).map(|i| change(Some(Place::Clip(i)), None, "Кусок убран")));

    // Фраза, которая уехала вместе со своим куском, новой не считается.
    let same: [fn(&Subtitle, &Subtitle) -> bool; 3] =
        [|a, b| a == b, |a, b| a.text == b.text, |a, b| a.from_ms < b.to_ms && b.from_ms < a.to_ms];
    let lines = pairs(&old.subtitles, &new.subtitles, &same);
    for (j, line) in new.subtitles.iter().enumerate() {
        match lines[j] {
            None => found.push(change(None, Some(Place::Line(j)), "Новая фраза")),
            Some(i) if old.subtitles[i].text != line.text => {
                found.push(change(Some(Place::Line(i)), Some(Place::Line(j)), "Другие слова"));
            }
            Some(i) => {
                // Время на ролике не в счёт: фраза ездит вместе со своим куском.
                let length = |line: &Subtitle| line.to_ms.saturating_sub(line.from_ms);
                let (was, now) = (length(&old.subtitles[i]), length(line));
                if was.abs_diff(now) >= cut::MIN_MS {
                    let what = if now < was { "Фраза короче" } else { "Фраза дольше" };
                    found.push(change(Some(Place::Line(i)), Some(Place::Line(j)), what));
                }
            }
        }
    }
    found.extend(
        gone(&lines, old.subtitles.len()).map(|i| change(Some(Place::Line(i)), None, "Фраза убрана")),
    );
    if old.subtitle_style != new.subtitle_style && !new.subtitles.is_empty() {
        found.push(change(Some(Place::Lines), Some(Place::Lines), "Другой вид субтитров"));
    }
    if old.music != new.music {
        let what = match (&old.music, &new.music) {
            (_, None) => "Музыка убрана",
            (Some(a), Some(b)) if a.file == b.file => "Музыка поправлена",
            _ => "Новая музыка",
        };
        let at = |scene: &Scene| scene.music.is_some().then_some(Place::Music);
        found.push(change(at(old), at(new), what));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moved_clip_is_one_change_and_its_words_go_with_it() {
        let clip = |file: &str| Clip { file: file.into(), to_ms: 2_000, ..Clip::default() };
        let line = |from_ms, text: &str| Subtitle { from_ms, to_ms: from_ms + 900, text: text.into() };
        let old = Scene {
            clips: vec![clip("а"), clip("б"), clip("в")],
            subtitles: vec![line(0, "раз"), line(4_000, "три")],
            ..Scene::default()
        };
        let mut new = Scene {
            clips: vec![clip("в"), clip("а"), clip("б")],
            subtitles: vec![line(0, "три"), line(2_000, "раз"), line(4_000, "два")],
            ..Scene::default()
        };
        let expected = [
            change(Some(Place::Clip(2)), Some(Place::Clip(0)), "Кусок переставлен"),
            change(None, Some(Place::Line(2)), "Новая фраза"),
        ];
        assert_eq!(changes(&old, &new), expected);
        assert_eq!(follow(&old, &mut new), [Some(2), Some(0), Some(1)]);
        assert_eq!(new.clips.iter().map(|clip| clip.id).collect::<Vec<_>>(), [3, 1, 2]);
        assert_eq!(changes(&old, &old), []);
        let mut longer = old.clone();
        longer.subtitles[0].to_ms = 1_800;
        assert_eq!(
            changes(&old, &longer),
            [change(Some(Place::Line(0)), Some(Place::Line(0)), "Фраза дольше")]
        );
    }
}
