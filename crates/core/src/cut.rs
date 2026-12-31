use crate::model::{Clip, Mark, Scene, Subtitle};

/// Короче этого не бывает ни кусок, ни фраза.
pub const MIN_MS: u64 = 300;

/// Отрезок прежнего ролика и где он стоит в новом.
struct Seg {
    old_from: u64,
    old_to: u64,
    new_from: u64,
}

fn starts(clips: &[Clip]) -> Vec<u64> {
    let ends = clips.iter().scan(0u64, |at, clip| {
        let from = *at;
        *at = at.saturating_add(clip.length_ms());
        Some(from)
    });
    ends.collect()
}

/// Даёт кускам номера: по ним различаются одинаковые. Половины разрезанного куска носят один.
pub(crate) fn number(clips: &mut [Clip]) {
    let mut last = clips.iter().map(|clip| clip.id).max().unwrap_or(0);
    for clip in clips.iter_mut().filter(|clip| clip.id == 0) {
        last = last.saturating_add(1);
        clip.id = last;
    }
}

fn numbered(clips: &[Clip]) -> Vec<Clip> {
    let mut clips = clips.to_vec();
    number(&mut clips);
    clips
}

/// Из какого прежнего куска взят каждый новый: тот же самый, иначе с тем же номером и общим отрезком.
fn segments(old: &[Clip], new: &[Clip]) -> Vec<Seg> {
    // Ролики, собранные до номеров, получают их так же, как при правке.
    let (old, new) = (numbered(old), numbered(new));
    let shared = |a: &Clip, b: &Clip| {
        (a.id == b.id && a.file == b.file).then(|| (a.from_ms.max(b.from_ms), a.to_ms.min(b.to_ms)))
    };
    let (old_at, new_at) = (starts(&old), starts(&new));
    let mut taken = vec![false; old.len()];
    let same: Vec<Option<usize>> = new
        .iter()
        .map(|clip| {
            let i = (0..old.len()).find(|i| !taken[*i] && old[*i] == *clip)?;
            taken[i] = true;
            Some(i)
        })
        .collect();
    let mut segments = Vec::new();
    for (j, clip) in new.iter().enumerate() {
        let found: Vec<usize> = match same[j] {
            Some(i) => vec![i],
            // Занятый таким же куском не в счёт: добавленный повтор не уводит фразы к себе.
            None => (0..old.len()).filter(|i| !taken[*i]).collect(),
        };
        // Отмена разреза собирает кусок из обеих половин: берётся всё, что не налегает друг на друга.
        let mut used: Vec<(u64, u64)> = Vec::new();
        for i in found {
            let Some((from, to)) = shared(&old[i], clip) else { continue };
            if from >= to || used.iter().any(|(start, end)| from < *end && *start < to) {
                continue;
            }
            used.push((from, to));
            segments.push(Seg {
                old_from: old_at[i] + (from - old[i].from_ms),
                old_to: old_at[i] + (to - old[i].from_ms),
                new_from: new_at[j] + (from - clip.from_ms),
            });
        }
    }
    segments.sort_by_key(|seg| seg.old_from);
    segments
}

/// Куда переехал миг прежнего ролика. Вырезанный встаёт на место разреза: метка не теряется.
pub fn moment(old: &[Clip], new: &[Clip], ms: u64) -> u64 {
    let segments = segments(old, new);
    if let Some(seg) = segments.iter().find(|seg| (seg.old_from..seg.old_to).contains(&ms)) {
        return seg.new_from + (ms - seg.old_from);
    }
    let before = segments.iter().rfind(|seg| seg.old_to <= ms);
    before.map_or(0, |seg| seg.new_from + (seg.old_to - seg.old_from))
}

/// Где в новом ролике оказался отрезок прежнего; `None` — этих кадров больше нет.
fn carried(segments: &[Seg], from: u64, to: u64) -> Option<(u64, u64)> {
    let mut parts: Vec<(u64, u64)> = segments
        .iter()
        .filter_map(|seg| {
            let (start, end) = (from.max(seg.old_from), to.min(seg.old_to));
            (start < end)
                .then(|| (seg.new_from + (start - seg.old_from), seg.new_from + (end - seg.old_from)))
        })
        .collect();
    parts.sort_unstable();
    // Разрезанный посередине кусок оставляет отрезок целым.
    parts.dedup_by(|next, last| {
        let is_joined = next.0 <= last.1;
        if is_joined {
            last.1 = last.1.max(next.1);
        }
        is_joined
    });
    let (start, end) = parts.into_iter().max_by_key(|(start, end)| end - start)?;
    // Хвостик, заехавший на соседний кусок, без своего куска не переезжает на чужой.
    (end - start >= MIN_MS.min(to.saturating_sub(from))).then_some((start, end))
}

/// То же для метки: время за концом ролика считается его последним мигом.
pub fn span(old: &[Clip], new: &[Clip], from: u64, to: u64) -> Option<(u64, u64)> {
    let total: u64 = old.iter().map(Clip::length_ms).sum();
    let from = from.min(total.saturating_sub(1));
    carried(&segments(old, new), from, to.min(total).max(from + 1))
}

/// Метка на времени едет со своим куском. Кусок убрали — слова остаются без времени, не на чужом.
pub fn move_mark(mark: &mut Mark, old: &[Clip], new: &[Clip]) {
    let Some(at) = mark.at_ms else { return };
    let moved = span(old, new, at, mark.to_ms.unwrap_or(at.saturating_add(1)));
    mark.at_ms = moved.map(|(from, _)| from);
    mark.to_ms = mark.to_ms.and(moved.map(|(_, to)| to));
}

/// Новые куски и субтитры при них: фраза едет со своим куском и уходит вместе с ним.
pub fn recut(scene: &Scene, mut clips: Vec<Clip>) -> Scene {
    number(&mut clips);
    let segments = segments(&scene.clips, &clips);
    let subtitles = scene.subtitles.iter().filter_map(|line| {
        let (from_ms, to_ms) = carried(&segments, line.from_ms, line.to_ms)?;
        Some(Subtitle { from_ms, to_ms, text: line.text.clone() })
    });
    let mut subtitles: Vec<Subtitle> = subtitles.collect();
    subtitles.sort_by_key(|line| line.from_ms);
    Scene { clips, subtitles, ..scene.clone() }
}

/// Режет кусок под `at`; `None` — резать негде.
pub fn split(clips: &[Clip], at: u64) -> Option<Vec<Clip>> {
    let mut clips = numbered(clips);
    let starts = starts(&clips);
    let (i, clip) = clips
        .iter()
        .enumerate()
        .find(|(i, clip)| (starts[*i]..starts[*i] + clip.length_ms()).contains(&at))?;
    let cut = clip.from_ms + (at - starts[i]);
    if cut < clip.from_ms + MIN_MS || cut + MIN_MS > clip.to_ms {
        return None;
    }
    let half = Clip { from_ms: cut, ..clip.clone() };
    clips[i].to_ms = cut;
    clips.insert(i + 1, half);
    Some(clips)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles_follow_their_clips() {
        let clip = |file: &str| Clip { file: file.into(), from_ms: 0, to_ms: 4_000, ..Clip::default() };
        let line = |from_ms, to_ms, text: &str| Subtitle { from_ms, to_ms, text: text.into() };
        let mut scene = Scene {
            clips: vec![clip("a"), clip("b")],
            subtitles: vec![line(1_000, 3_000, "первая"), line(5_000, 6_000, "вторая")],
            ..Scene::default()
        };
        scene.part_ids();
        let (a, b) = (scene.clips[0].clone(), scene.clips[1].clone());
        let cut = recut(&scene, split(&scene.clips, 2_000).unwrap());
        assert_eq!(cut.subtitles, scene.subtitles);
        let swapped = recut(&scene, vec![b.clone(), a]);
        assert_eq!(swapped.subtitles, [line(1_000, 2_000, "вторая"), line(5_000, 7_000, "первая")]);
        let alone = recut(&scene, vec![b.clone()]);
        assert_eq!(alone.subtitles, [line(1_000, 2_000, "вторая")]);
        assert_eq!(moment(&scene.clips, &alone.clips, 2_000), 0);
        assert_eq!(moment(&scene.clips, &alone.clips, 5_500), 1_500);
        assert_eq!(span(&scene.clips, &swapped.clips, 1_000, 4_000), Some((5_000, 8_000)));
        assert_eq!(span(&scene.clips, &swapped.clips, 3_000, 5_000), Some((7_000, 8_000)));
        // Фраза чуть заехала на второй кусок: без первого от неё не остаётся обрывок.
        let over = Scene { subtitles: vec![line(0, 4_100, "первая")], ..scene.clone() };
        assert!(recut(&over, vec![b]).subtitles.is_empty());
    }

    #[test]
    fn marks_tell_twin_clips_apart() {
        let clip = |file: &str| Clip { file: file.into(), from_ms: 0, to_ms: 3_000, ..Clip::default() };
        let mut scene = Scene { clips: vec![clip("a"), clip("a"), clip("b")], ..Scene::default() };
        // Ролик, собранный до номеров: прежние куски приходят без них.
        let stored = scene.clips.clone();
        scene.part_ids();
        let [first, second, other] = [0, 1, 2].map(|i| scene.clips[i].clone());
        let on_second = |new: &[Clip]| span(&stored, new, 3_400, 5_500);
        assert_eq!(on_second(&[second.clone(), other.clone()]), Some((400, 2_500)));
        assert_eq!(on_second(&[first.clone(), other.clone()]), None);
        assert_eq!(on_second(&[second, first.clone(), other]), Some((400, 2_500)));
        assert_eq!(on_second(&split(&scene.clips, 4_500).unwrap()), Some((3_400, 5_500)));
        // Первую половину удлинили внахлёст на вторую: у нетронутой метка остаётся.
        let halves = split(&[Clip { to_ms: 6_000, ..clip("a") }], 3_000).unwrap();
        let mut longer = halves.clone();
        longer[0].to_ms = 4_000;
        assert_eq!(span(&halves, &longer, 5_000, 5_500), Some((6_000, 6_500)));
        // Отмена разреза: кадры обеих половин на месте.
        let whole = [Clip { id: halves[0].id, to_ms: 6_000, ..clip("a") }];
        assert_eq!(span(&halves, &whole, 5_000, 5_500), Some((5_000, 5_500)));
        assert_eq!(span(&halves, &whole, 1_000, 5_500), Some((1_000, 5_500)));
        let mut mark = Mark { at_ms: Some(3_400), to_ms: Some(5_500), ..Mark::default() };
        move_mark(&mut mark, &stored, &[first]);
        assert_eq!((mark.at_ms, mark.to_ms), (None, None));
    }
}
