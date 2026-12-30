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

/// Из какого прежнего куска взят каждый новый: тот же самый, иначе кусок того же файла с общим отрезком.
fn segments(old: &[Clip], new: &[Clip], kept: &[Option<usize>]) -> Vec<Seg> {
    let shared =
        |a: &Clip, b: &Clip| (a.file == b.file).then(|| (a.from_ms.max(b.from_ms), a.to_ms.min(b.to_ms)));
    let (old_at, new_at) = (starts(old), starts(new));
    let mut taken = vec![false; old.len()];
    let same: Vec<Option<usize>> = new
        .iter()
        .enumerate()
        .map(|(j, clip)| {
            // Монтаж сам знает, какой кусок куда встал: два одинаковых по содержимому не различить.
            if let Some(i) = kept.get(j).copied().flatten().filter(|i| *i < old.len()) {
                taken[i] = true;
                return Some(i);
            }
            let i = (0..old.len()).find(|i| !taken[*i] && old[*i] == *clip)?;
            taken[i] = true;
            Some(i)
        })
        .collect();
    let mut segments = Vec::new();
    for (j, clip) in new.iter().enumerate() {
        let found = same[j].or_else(|| {
            // Занятый таким же куском не в счёт: добавленный повтор не уводит фразы к себе.
            (0..old.len())
                .filter(|i| !taken[*i] && shared(&old[*i], clip).is_some_and(|(from, to)| from < to))
                .max_by_key(|i| shared(&old[*i], clip).map_or(0, |(from, to)| to - from))
        });
        let Some((i, (from, to))) = found.and_then(|i| Some((i, shared(&old[i], clip)?))) else { continue };
        segments.push(Seg {
            old_from: old_at[i] + (from - old[i].from_ms),
            old_to: old_at[i] + (to - old[i].from_ms),
            new_from: new_at[j] + (from - clip.from_ms),
        });
    }
    segments.sort_by_key(|seg| seg.old_from);
    segments
}

/// Куда переехал миг прежнего ролика. Вырезанный встаёт на место разреза: метка не теряется.
pub fn moment(old: &[Clip], new: &[Clip], ms: u64) -> u64 {
    let segments = segments(old, new, &[]);
    if let Some(seg) = segments.iter().find(|seg| (seg.old_from..seg.old_to).contains(&ms)) {
        return seg.new_from + (ms - seg.old_from);
    }
    let before = segments.iter().rfind(|seg| seg.old_to <= ms);
    before.map_or(0, |seg| seg.new_from + (seg.old_to - seg.old_from))
}

/// Куда уезжает отрезок: конец держится за кусок, в котором он стоял, а не за начало следующего.
pub fn span(old: &[Clip], new: &[Clip], from: u64, to: u64) -> (u64, u64) {
    let start = moment(old, new, from);
    let end = moment(old, new, to.saturating_sub(1)).saturating_add(1);
    if end > start {
        return (start, end);
    }
    // Куски отрезка разъехались: он остаётся у своего начала той же длины.
    let total = new.iter().map(Clip::length_ms).sum();
    (start, start.saturating_add(to.saturating_sub(from)).min(total))
}

/// Метка на времени едет вместе со своим куском.
pub fn move_mark(mark: &mut Mark, old: &[Clip], new: &[Clip]) {
    match (mark.at_ms, mark.to_ms) {
        (Some(at), Some(to)) => {
            let (at, to) = span(old, new, at, to);
            (mark.at_ms, mark.to_ms) = (Some(at), Some(to));
        }
        _ => mark.at_ms = mark.at_ms.map(|ms| moment(old, new, ms)),
    }
}

/// Новые куски и субтитры при них: фраза едет со своим куском и уходит вместе с ним.
pub fn recut(scene: &Scene, clips: Vec<Clip>, kept: &[Option<usize>]) -> Scene {
    let segments = segments(&scene.clips, &clips, kept);
    let subtitles = scene.subtitles.iter().filter_map(|line| {
        let mut parts: Vec<(u64, u64)> = segments
            .iter()
            .filter_map(|seg| {
                let (from, to) = (line.from_ms.max(seg.old_from), line.to_ms.min(seg.old_to));
                (from < to)
                    .then(|| (seg.new_from + (from - seg.old_from), seg.new_from + (to - seg.old_from)))
            })
            .collect();
        parts.sort_unstable();
        // Разрезанный посередине кусок оставляет фразу целой.
        parts.dedup_by(|next, last| {
            let is_joined = next.0 <= last.1;
            if is_joined {
                last.1 = last.1.max(next.1);
            }
            is_joined
        });
        let (from_ms, to_ms) = parts.into_iter().max_by_key(|(from, to)| to - from)?;
        // Хвостик, заехавший на соседний кусок, без своего куска не остаётся пустой полоской.
        let is_scrap = to_ms - from_ms < MIN_MS.min(line.to_ms.saturating_sub(line.from_ms));
        (!is_scrap).then(|| Subtitle { from_ms, to_ms, text: line.text.clone() })
    });
    let mut subtitles: Vec<Subtitle> = subtitles.collect();
    subtitles.sort_by_key(|line| line.from_ms);
    Scene { clips, subtitles, ..scene.clone() }
}

/// Режет кусок под `at`; `None` — резать негде.
pub fn split(clips: &[Clip], at: u64) -> Option<(Vec<Clip>, Vec<Option<usize>>)> {
    let starts = starts(clips);
    let (i, clip) = clips
        .iter()
        .enumerate()
        .find(|(i, clip)| (starts[*i]..starts[*i] + clip.length_ms()).contains(&at))?;
    let cut = clip.from_ms + (at - starts[i]);
    if cut < clip.from_ms + MIN_MS || cut + MIN_MS > clip.to_ms {
        return None;
    }
    let mut kept: Vec<Option<usize>> = (0..clips.len()).map(Some).collect();
    kept.insert(i + 1, Some(i));
    let mut clips = clips.to_vec();
    clips[i].to_ms = cut;
    clips.insert(i + 1, Clip { from_ms: cut, ..clip.clone() });
    Some((clips, kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles_follow_their_clips() {
        let clip = |file: &str| Clip { file: file.into(), from_ms: 0, to_ms: 4_000, ..Clip::default() };
        let line = |from_ms, to_ms, text: &str| Subtitle { from_ms, to_ms, text: text.into() };
        let scene = Scene {
            clips: vec![clip("a"), clip("b")],
            subtitles: vec![line(1_000, 3_000, "первая"), line(5_000, 6_000, "вторая")],
            ..Scene::default()
        };
        let (clips, kept) = split(&scene.clips, 2_000).unwrap();
        let cut = recut(&scene, clips, &kept);
        assert_eq!(cut.subtitles, scene.subtitles);
        let swapped = recut(&scene, vec![clip("b"), clip("a")], &[Some(1), Some(0)]);
        assert_eq!(swapped.subtitles, [line(1_000, 2_000, "вторая"), line(5_000, 7_000, "первая")]);
        let alone = recut(&scene, vec![clip("b")], &[Some(1)]);
        assert_eq!(alone.subtitles, [line(1_000, 2_000, "вторая")]);
        assert_eq!(moment(&scene.clips, &alone.clips, 2_000), 0);
        assert_eq!(moment(&scene.clips, &alone.clips, 5_500), 1_500);
        assert_eq!(span(&scene.clips, &swapped.clips, 1_000, 4_000), (5_000, 8_000));
        assert_eq!(span(&scene.clips, &swapped.clips, 3_000, 5_000), (7_000, 8_000));
        // Из двух одинаковых убрали первый: его фраза уходит, фраза второго остаётся.
        let twins = Scene { clips: vec![clip("a"), clip("a")], ..scene.clone() };
        let second = recut(&twins, vec![clip("a")], &[Some(1)]);
        assert_eq!(second.subtitles, [line(1_000, 2_000, "вторая")]);
        // Фраза чуть заехала на второй кусок: без первого от неё не остаётся обрывок.
        let over = Scene { subtitles: vec![line(0, 4_100, "первая")], ..scene.clone() };
        assert!(recut(&over, vec![clip("b")], &[Some(1)]).subtitles.is_empty());
    }
}
