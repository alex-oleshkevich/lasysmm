use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Bounds, Context, Div, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Window,
    canvas, deferred, div, fill, point, prelude::*, px, size,
};
use lasysmm_core::cut;
use lasysmm_core::model::{Clip, Mark, Scene};
use lasysmm_core::reel::THUMBS_PER_SECOND;

use crate::app::Workspace;
use crate::chat::clock;
use crate::editor::FIELD;
use crate::hand::Part;
use crate::theme::{self, colors};
use crate::trace::{Spot, between};
use crate::ui;

pub const PANEL: f32 = 188.0;
const LEFT: f32 = 104.0;
const RIGHT: f32 = 20.0;
const THUMB: f32 = 46.0;
const GAP: f32 = 3.0;
const SNAP: f32 = 7.0;

/// Верх и высота каждой дорожки внутри панели.
pub const ROWS: [(&str, &str, f32, f32); 3] =
    [("video", "Видео", 35.0, 52.0), ("subtitles", "Субтитры", 94.0, 32.0), ("music", "Музыка", 133.0, 36.0)];

/// Открытый ролик: что в нём и где лежат кадры для ленты.
pub struct Track {
    pub dir: PathBuf,
    pub scene: Scene,
    thumbs: u64,
    wave: Vec<f32>,
}

impl Track {
    pub fn open(dir: PathBuf, scene: Scene) -> Self {
        let thumbs = (1..).take_while(|i| dir.join(format!("t{i:03}.jpg")).is_file()).count() as u64;
        let wave = std::fs::read(dir.join("wave.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { dir, scene, thumbs, wave }
    }

    /// Ближайший кадр ленты, но только из своего куска.
    fn thumb(&self, ms: u64, from: u64, to: u64) -> PathBuf {
        let tick = |ms: u64| ms * THUMBS_PER_SECOND / 1000;
        let first = (from * THUMBS_PER_SECOND).div_ceil(1000);
        let n = tick(ms).max(first).min(tick(to.saturating_sub(1))) + 1;
        let n = n.min(self.thumbs.max(1));
        self.dir.join(format!("t{n:03}.jpg"))
    }

    /// Где это место файла стоит в собранном ролике и в каких пределах его куска.
    fn built(&self, file: &str, source_ms: u64) -> Option<(u64, u64, u64)> {
        let mut start = 0;
        self.scene.clips.iter().find_map(|clip| {
            let from = start;
            start += clip.length_ms();
            (clip.file == file && (clip.from_ms..=clip.to_ms).contains(&source_ms))
                .then(|| (from + source_ms - clip.from_ms, from, start))
        })
    }
}

fn cuts(scene: &Scene) -> Vec<u64> {
    let ends = scene.clips.iter().scan(0, |at, clip| {
        *at += clip.length_ms();
        Some(*at)
    });
    ends.collect()
}

/// Ручки по краям выбранного куска или фразы.
fn handles(color: Hsla) -> Div {
    let side = || div().absolute().top_0().h_full().w(px(5.0)).bg(color);
    div().absolute().inset_0().border_2().border_color(color).child(side().left_0()).child(side().right_0())
}

/// По кадру из середины каждого куска.
pub fn pieces(dir: &Path, scene: &Scene) -> Vec<PathBuf> {
    let mut start = 0;
    let pieces = scene.clips.iter().map(|clip| {
        let middle = start + clip.length_ms() / 2;
        start += clip.length_ms();
        dir.join(format!("t{:03}.jpg", middle * THUMBS_PER_SECOND / 1000 + 1))
    });
    pieces.collect()
}

/// Протягивание по дорожке. Пока сдвиг мал, это просто клик.
#[derive(Clone, Copy)]
pub struct Pull {
    from: f32,
    to: f32,
    row: Option<&'static str>,
}

impl Workspace {
    pub fn timeline(&self, room_w: f32, cx: &mut Context<Self>) -> Option<Div> {
        let c = colors(cx);
        let track = self.track.as_ref()?;
        let scene = self.reel_scene().unwrap_or_else(|| track.scene.clone());
        let total = self.reel_total().unwrap_or_else(|| scene.duration_ms()).max(1);
        let picked = self.picked_part();
        let width = (room_w - LEFT - RIGHT).max(100.0);
        let x = move |ms: u64| ms as f32 / total as f32 * width;
        let at = self.player.as_ref().map_or(0, |player| player.read(cx).position_ms());
        let at = self.on_tracks(at);
        let bounds = self.track_bounds.clone();

        let step = [1, 2, 5, 10, 15].into_iter().find(|s| x(s * 1000) >= 70.0).unwrap_or(30);
        let ruler = (0..=total / 1000 / step)
            .map(|i| i * step * 1000)
            .take_while(|ms| x(*ms) < width - 20.0)
            .map(|ms| {
                div()
                    .absolute()
                    .top(px(10.0))
                    .left(px(x(ms)))
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .text_color(c.dim)
                    .whitespace_nowrap()
                    .child(clock(ms))
            });
        let row = |i: usize, left: f32, width: f32| {
            let (_, _, top, height) = ROWS[i];
            div()
                .absolute()
                .top(px(top))
                .left(px(left))
                .w(px(width.max(2.0)))
                .h(px(height))
                .rounded(px(5.0))
                .overflow_hidden()
        };
        let mut start = 0;
        let mut clips = scene
            .clips
            .iter()
            .enumerate()
            .map(|(n, clip): (usize, &Clip)| {
                let from = start;
                start += clip.length_ms();
                let room = x(start) - x(from) - GAP;
                let count = (room / THUMB).ceil().max(1.0) as u64;
                let pictures = (0..count).map(|i| {
                    // Ленту берут из прежней сборки: кусок ищется в ней по месту в своём файле.
                    let inside = ((i as f32 + 0.5) * THUMB / width * total as f32) as u64;
                    let picture = track.built(&clip.file, clip.from_ms + inside.min(clip.length_ms()));
                    let picture = picture.map(|(ms, from, to)| ui::photo(track.thumb(ms, from, to)));
                    div().flex_none().w(px(THUMB)).h_full().children(picture.map(|p| p.size_full()))
                });
                // Кусок, который переставил агент, приподнят и едет поверх остальных.
                let drift = self.trace.drift(n, cx);
                let (left, room, lift) = match drift {
                    Some((k, old, is_moved)) => {
                        let old = (old.0 * width, (old.1 - old.0) * width - GAP);
                        let (left, room) = between(old, (x(from), room), k);
                        (left, room, if is_moved { 8.0 * (k * std::f32::consts::PI).sin() } else { 0.0 })
                    }
                    None => (x(from), room, 0.0),
                };
                let is_over = drift.is_some_and(|(_, _, is_moved)| is_moved);
                let piece = row(0, left, room)
                    .top(px(ROWS[0].2 - lift))
                    .flex()
                    .bg(c.track)
                    .cursor_pointer()
                    .children(pictures)
                    .child(self.trace.measure(Spot::Clip(n)))
                    .when(picked == Some(Part::Clip(n)), |row| row.child(handles(c.ink)));
                (is_over, piece)
            })
            .collect::<Vec<_>>();
        clips.sort_by_key(|(is_over, _)| *is_over);
        let clips = clips.into_iter().map(|(_, piece)| piece);
        let subtitles = scene.subtitles.iter().enumerate().map(|(n, line)| {
            let new = (x(line.from_ms), x(line.to_ms) - x(line.from_ms) - GAP);
            let ((left, room), alpha) = match self.trace.drift_line(&line.text, cx) {
                Some((k, Some(old))) => {
                    (between((old.0 * width, (old.1 - old.0) * width - GAP), new, k), 1.0)
                }
                Some((k, None)) => (new, k),
                None => (new, 1.0),
            };
            row(1, left, room)
                .opacity(alpha)
                .border_1()
                .border_color(c.border)
                .bg(c.paper)
                .px(px(9.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .child(div().min_w_0().truncate().child(line.text.replace('\n', " ")))
                .cursor_pointer()
                .child(self.trace.measure(Spot::Line(n)))
                .when(picked == Some(Part::Line(n)), |row| row.child(handles(c.ink)))
        });
        let subtitles = subtitles.collect::<Vec<_>>();
        let has_music = scene.music.is_some();
        let music = row(2, 0.0, width)
            .bg(c.track)
            .when(has_music, |row| row.child(wave(track.wave.clone(), c.dim)))
            .when(picked == Some(Part::Music), |row| row.border_1().border_color(c.ink))
            .when(has_music, |row| {
                let count = scene.clips.len().saturating_sub(1);
                row.children(
                    cuts(&scene)
                        .into_iter()
                        .take(count)
                        .map(|ms| div().absolute().top_0().h_full().w(px(1.0)).left(px(x(ms))).bg(c.ink)),
                )
            });

        let ranges = self
            .draft()
            .marks
            .iter()
            .enumerate()
            .filter_map(|(i, mark)| {
                let is_open = self.field.as_ref().is_some_and(|field| field.index == Some(i));
                if is_open { None } else { self.range(mark, i, x, cx) }
            })
            .collect::<Vec<_>>();
        let sent = self.trace.pins().iter().filter_map(|pin| {
            let (from, to) = self.span_on_tracks(pin.mark.at_ms?, pin.mark.to_ms?)?;
            let (_, _, top, height) = row_of(&pin.mark);
            Some(
                div()
                    .absolute()
                    .top(px(top - 1.0))
                    .left(px(x(from)))
                    .w(px((x(to) - x(from) - GAP).max(6.0)))
                    .h(px(height + 2.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(theme::mark_edge())
                    .bg(gpui::white().opacity(0.45))
                    .opacity(pin.alpha)
                    .flex()
                    .items_center()
                    .pl(px(4.0))
                    .child(ui::sent_pin(pin.n, pin.is_done)),
            )
        });
        let sent = sent.collect::<Vec<_>>();
        let open = self.field.as_ref().and_then(|field| {
            let n = field.index.unwrap_or(self.draft().marks.len());
            let range = self.range(&field.mark, n, x, cx)?;
            let left = x(self.on_tracks(field.mark.at_ms?)).min(width - FIELD).max(0.0);
            let top = row_of(&field.mark).2 - 52.0;
            let field = self.field_box(field, cx).absolute().top(px(top)).left(px(left));
            Some(div().child(range).child(deferred(field).with_priority(2)))
        });
        let hint = self.reel_hint().map(|text| {
            div()
                .absolute()
                .top(px(2.0))
                .left(px(width / 2.0 - 90.0))
                .px(px(8.0))
                .rounded(px(5.0))
                .bg(c.ink)
                .text_color(c.paper)
                .text_size(px(12.0))
                .child(ui::text(text))
        });
        let pulled = self.pull.filter(|pull| pull.is_range()).and_then(|pull| {
            let i = ROWS.iter().position(|(id, ..)| Some(*id) == pull.row)?;
            let (from, to) = (pull.from.min(pull.to), pull.from.max(pull.to));
            Some(yellow(row(i, from, to - from)))
        });

        Some(
            div()
                .relative()
                .flex_none()
                .w_full()
                .h(px(PANEL))
                .border_t_1()
                .border_color(c.line)
                .children(ROWS.iter().map(|(_, label, top, height)| {
                    div()
                        .absolute()
                        .left(px(20.0))
                        .top(px(*top))
                        .h(px(*height))
                        .flex()
                        .items_center()
                        .text_size(px(13.0))
                        .text_color(c.dim)
                        .child(ui::text(*label))
                }))
                .child(
                    div()
                        .id("tracks")
                        .absolute()
                        .top_0()
                        .left(px(LEFT))
                        .w(px(width))
                        .h_full()
                        .cursor_text()
                        .child(
                            canvas(move |found, _, _| bounds.set(found), |_, _, _, _| {})
                                .absolute()
                                .inset_0()
                                .size_full(),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, event: &MouseDownEvent, window, cx| {
                                // Протяжка по дорожке ставит отрезок, а не выделяет текст.
                                cx.stop_propagation();
                                view.start_pull(event, window, cx);
                            }),
                        )
                        .children(ruler)
                        .children(clips)
                        .children(subtitles)
                        .child(music)
                        .children(sent)
                        .children(ranges)
                        .children(pulled)
                        .children(open)
                        .children(hint)
                        .child(
                            div()
                                .absolute()
                                .top(px(26.0))
                                .left(px(x(at) - 1.0))
                                .w(px(2.0))
                                .h(px(PANEL - 45.0))
                                .bg(c.ink),
                        ),
                ),
        )
    }

    fn range(
        &self,
        mark: &Mark,
        i: usize,
        x: impl Fn(u64) -> f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (from, to) = self.span_on_tracks(mark.at_ms?, mark.to_ms?)?;
        let (_, _, top, height) = row_of(mark);
        let band = div()
            .id(("range", i))
            .absolute()
            .top(px(top - 1.0))
            .left(px(x(from)))
            .w(px((x(to) - x(from) - GAP).max(6.0)))
            .h(px(height + 2.0))
            .rounded(px(5.0));
        Some(
            yellow(band)
                .flex()
                .items_center()
                .pl(px(4.0))
                .cursor_pointer()
                .child(ui::pin(i + 1))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if i < view.draft().marks.len() {
                            view.reopen(i, window, cx);
                        }
                    }),
                )
                .into_any_element(),
        )
    }

    fn start_pull(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.save_field(cx);
        window.focus(&self.focus, cx);
        let bounds = self.track_bounds.get();
        let from = f32::from(event.position.x - bounds.origin.x);
        let y = f32::from(event.position.y - bounds.origin.y);
        let row = ROWS.iter().find(|(_, _, top, height)| y >= *top && y < top + height).map(|row| row.0);
        // С Shift метка ставится и поверх кусков.
        let width = f32::from(bounds.size.width).max(1.0);
        if let Some(row) = row
            && !event.modifiers.shift
            && self.grab_part(row, from, width, cx)
        {
            return cx.notify();
        }
        self.drop_pick(window, cx);
        self.pull = Some(Pull { from, to: from, row });
        if row.is_none() {
            self.seek_to(from, window, cx);
        }
        cx.notify();
    }

    pub fn move_pull(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.track_bounds.get();
        self.move_part(f32::from(event.position.x - bounds.origin.x), cx);
        let Some(pull) = &mut self.pull else { return };
        pull.to = f32::from(event.position.x - bounds.origin.x).clamp(0.0, f32::from(bounds.size.width));
        let (to, is_ruler) = (pull.to, pull.row.is_none());
        if is_ruler {
            self.seek_to(to, window, cx);
        }
        cx.notify();
    }

    pub fn end_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(x) = self.drop_part(window, cx) {
            self.seek_to(x, window, cx);
        }
        let Some(pull) = self.pull.take() else { return };
        cx.notify();
        let Some(row) = pull.row else { return };
        if !pull.is_range() {
            self.seek_to(pull.from, window, cx);
            return;
        }
        let mut from = self.snapped(pull.from.min(pull.to));
        let mut to = self.snapped(pull.from.max(pull.to));
        // Пока ролик собирается, дорожки уже новые, а метка ставится на прежний.
        if let (Some(scene), Some(built)) = (self.reel_scene(), self.scene()) {
            let Some(found) = cut::span(&scene.clips, &built.clips, from, to) else {
                self.notice = Some("Этот кусок ещё собирается: поставьте метку чуть позже".into());
                return;
            };
            (from, to) = found;
        }
        if to <= from {
            return;
        }
        if let Some(player) = self.player.clone() {
            player.update(cx, |player, cx| player.seek(from, window, cx));
        }
        let mark = Mark { at_ms: Some(from), to_ms: Some(to), layer: Some(row.into()), ..Mark::default() };
        self.open_field(mark, None, window, cx);
    }

    /// Где место собранного ролика стоит на дорожках.
    fn on_tracks(&self, ms: u64) -> u64 {
        match (self.scene(), self.reel_scene()) {
            (Some(built), Some(scene)) => cut::moment(&built.clips, &scene.clips, ms),
            _ => ms,
        }
    }

    /// Метки живут во времени сборки, а дорожки под ними могут быть уже новыми.
    fn span_on_tracks(&self, from: u64, to: u64) -> Option<(u64, u64)> {
        match (self.scene(), self.reel_scene()) {
            (Some(built), Some(scene)) => cut::span(&built.clips, &scene.clips, from, to),
            _ => Some((from, to)),
        }
    }

    fn seek_to(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let mut ms = self.ms_at(x);
        if let (Some(scene), Some(built)) = (self.reel_scene(), self.scene()) {
            ms = cut::moment(&scene.clips, &built.clips, ms);
        }
        if let Some(player) = self.player.clone() {
            player.update(cx, |player, cx| player.seek(ms, window, cx));
        }
    }

    fn ms_at(&self, x: f32) -> u64 {
        // Мышь стоит над нарисованными дорожками, а они могут быть новее сборки.
        let total = self.reel_scene().map_or(0, |scene| scene.duration_ms());
        let width = f32::from(self.track_bounds.get().size.width).max(1.0);
        ((x / width).clamp(0.0, 1.0) * total as f32) as u64
    }

    /// Рядом со склейкой или краем субтитра отрезок прилипает к ним.
    fn snapped(&self, x: f32) -> u64 {
        let ms = self.ms_at(x);
        let near = self.ms_at(SNAP);
        let Some(scene) = self.reel_scene() else { return ms };
        let edges = scene.subtitles.iter().flat_map(|line| [line.from_ms, line.to_ms]);
        cuts(&scene)
            .into_iter()
            .chain(edges)
            .chain([0])
            .min_by_key(|edge| edge.abs_diff(ms))
            .filter(|edge| edge.abs_diff(ms) <= near)
            .unwrap_or(ms / 100 * 100)
    }
}

impl Pull {
    fn is_range(self) -> bool {
        self.row.is_some() && (self.to - self.from).abs() > 4.0
    }
}

fn row_of(mark: &Mark) -> (&'static str, &'static str, f32, f32) {
    ROWS.into_iter().find(|(id, ..)| Some(*id) == mark.layer.as_deref()).unwrap_or(ROWS[0])
}

fn yellow<T: Styled>(element: T) -> T {
    element.bg(theme::mark().opacity(0.55)).border_1().border_color(theme::mark_line())
}

fn wave(peaks: Vec<f32>, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            let step = f32::from(bounds.size.width) / peaks.len().max(1) as f32;
            let height = f32::from(bounds.size.height);
            for (i, peak) in peaks.iter().enumerate() {
                let bar = (peak * (height - 8.0)).max(1.0);
                let corner = bounds.origin + point(px(i as f32 * step), px((height - bar) / 2.0));
                window.paint_quad(fill(Bounds::new(corner, size(px((step * 0.6).max(1.0)), px(bar))), color));
            }
        },
    )
    .absolute()
    .size_full()
}
