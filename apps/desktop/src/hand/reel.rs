use std::collections::HashMap;

use gpui::{Context, Div, Entity, Subscription, Window, div, prelude::*, px};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use lasysmm_core::cut::{self, MIN_MS};
use lasysmm_core::library::{Kind, kind};
use lasysmm_core::media;
use lasysmm_core::model::{Clip, Layer, Music, Scene, SubtitleStyle};
use lasysmm_core::reel::max_ms;
use lasysmm_core::render::{self, FONTS};

use super::{COLORS, Pick};
use crate::app::Workspace;
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

/// Ближе этого к краю куска или фразы тянут сам край.
const EDGE: f32 = 9.0;
/// Столько стоит на кадре новый снимок.
const STILL_MS: u64 = 3_000;

#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Clip(usize),
    Line(usize),
    Music,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Grip {
    Left,
    Body,
    Right,
}

struct Drag {
    part: Part,
    grip: Grip,
    /// Сборка в момент захвата: правка считается от неё.
    base: Scene,
    from: f32,
    now: f32,
    ms_per_px: f32,
    is_moving: bool,
}

struct Words {
    line: usize,
    input: Entity<TextareaState>,
    _listen: Subscription,
}

/// Что человек держит руками на дорожках.
#[derive(Default)]
pub struct Reel {
    pub picked: Option<Part>,
    drag: Option<Drag>,
    words: Option<Words>,
    /// Субтитр тянут по кадру: где взяли и где держат, в долях высоты.
    lift: Option<(f32, f32)>,
    /// Длина файлов клиента; `None` у снимка.
    pub lengths: HashMap<String, Option<u64>>,
    /// Чьи это файлы: у другого клиента под тем же именем другое видео.
    client: i64,
}

impl Reel {
    pub fn let_go(&mut self) {
        self.picked = None;
        self.drag = None;
        self.words = None;
        self.lift = None;
    }
}

fn starts(scene: &Scene) -> Vec<u64> {
    let ends = scene.clips.iter().scan(0, |at, clip| {
        let from = *at;
        *at += clip.length_ms();
        Some(from)
    });
    ends.collect()
}

fn shifted(at: u64, by: f32, least: u64, most: u64) -> u64 {
    (at as f64 + f64::from(by)).round().clamp(least as f64, most.max(least) as f64) as u64
}

/// Сборка с тем, что сейчас тянут, и откуда взят каждый её кусок.
fn dragged(drag: &Drag, lengths: &HashMap<String, Option<u64>>) -> (Scene, Vec<Option<usize>>) {
    let mut scene = drag.base.clone();
    let by = (drag.now - drag.from) * drag.ms_per_px;
    let total = scene.duration_ms();
    let mut kept: Vec<Option<usize>> = (0..scene.clips.len()).map(Some).collect();
    let scene = match drag.part {
        Part::Clip(i) => {
            let Some(clip) = scene.clips.get(i).cloned() else { return (scene, kept) };
            let mut clips = scene.clips.clone();
            let most = lengths.get(&clip.file).copied().flatten().unwrap_or(u64::MAX);
            match drag.grip {
                Grip::Left => {
                    clips[i].from_ms = shifted(clip.from_ms, by, 0, clip.to_ms.saturating_sub(MIN_MS));
                }
                Grip::Right => clips[i].to_ms = shifted(clip.to_ms, by, clip.from_ms + MIN_MS, most),
                Grip::Body => {
                    let at = (drag.now * drag.ms_per_px).max(0.0) as u64;
                    let starts = starts(&drag.base);
                    let before = |j: &usize| starts[*j] + drag.base.clips[*j].length_ms() / 2 < at;
                    let to = (0..clips.len()).filter(|j| *j != i).filter(before).count();
                    let moved = clips.remove(i);
                    clips.insert(to, moved);
                    let moved = kept.remove(i);
                    kept.insert(to, moved);
                }
            }
            cut::recut(&scene, clips, &kept)
        }
        Part::Line(i) => {
            let least = i.checked_sub(1).and_then(|j| scene.subtitles.get(j)).map_or(0, |line| line.to_ms);
            let most = scene.subtitles.get(i + 1).map_or(total, |line| line.from_ms);
            if let Some(line) = scene.subtitles.get_mut(i) {
                let length = line.to_ms - line.from_ms;
                match drag.grip {
                    Grip::Left => {
                        line.from_ms = shifted(line.from_ms, by, least, line.to_ms.saturating_sub(MIN_MS));
                    }
                    Grip::Right => line.to_ms = shifted(line.to_ms, by, line.from_ms + MIN_MS, most),
                    Grip::Body => {
                        line.from_ms = shifted(line.from_ms, by, least, most.saturating_sub(length));
                        line.to_ms = line.from_ms + length;
                    }
                }
            }
            scene
        }
        Part::Music => {
            if let Some(music) = &mut scene.music {
                let most = lengths.get(&music.file).copied().flatten().unwrap_or(0).saturating_sub(1_000);
                // Дорожку тянут вправо — ролик начинается с более раннего места песни.
                music.from_ms = shifted(music.from_ms, -by, 0, most);
            }
            scene
        }
    };
    (scene, kept)
}

impl Workspace {
    pub fn can_cut(&self) -> bool {
        self.can_edit() && self.scene().is_some_and(Scene::is_video)
    }

    /// Дорожки с тем, что ещё тянут или собирают.
    pub fn reel_scene(&self) -> Option<Scene> {
        match &self.hand.reel.drag {
            Some(drag) if drag.is_moving => Some(dragged(drag, &self.hand.reel.lengths).0),
            _ => self.hand_scene(),
        }
    }

    /// Пока тянут, масштаб дорожек не меняется.
    pub fn reel_total(&self) -> Option<u64> {
        self.hand.reel.drag.as_ref().filter(|drag| drag.is_moving).map(|drag| drag.base.duration_ms())
    }

    /// Подпись над дорожкой, пока тянут край куска.
    pub fn reel_hint(&self) -> Option<String> {
        let drag = self.hand.reel.drag.as_ref().filter(|drag| drag.is_moving && drag.grip != Grip::Body)?;
        let Part::Clip(i) = drag.part else { return None };
        let seconds = |scene: &Scene| scene.clips.get(i).map_or(0, Clip::length_ms) as f32 / 1000.0;
        let now = dragged(drag, &self.hand.reel.lengths).0;
        let text = format!("кусок {}: {:.1} с → {:.1} с", i + 1, seconds(&drag.base), seconds(&now));
        Some(text.replace('.', ","))
    }

    /// Узнаёт длину файлов ролика: дальше неё кусок не тянется.
    pub fn load_lengths(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.chat().map(|chat| chat.client_id) else { return };
        if self.hand.reel.client != client {
            self.hand.reel.client = client;
            self.hand.reel.lengths.clear();
        }
        let Some(scene) = self.scene() else { return };
        let music = scene.music.iter().map(|music| &music.file);
        let names: Vec<String> = scene
            .clips
            .iter()
            .map(|clip| &clip.file)
            .chain(music)
            .filter(|name| !self.hand.reel.lengths.contains_key(*name))
            .cloned()
            .collect();
        if names.is_empty() {
            return;
        }
        let store = hub(cx).store.clone();
        let work = cx.background_spawn(async move {
            let length = |name: &String| {
                if kind(name) == Some(Kind::Picture) {
                    return Some(None);
                }
                Some(Some(media::probe(&store.file(client, name).ok()?).ok()?.duration_ms))
            };
            names.into_iter().filter_map(|name| Some((length(&name)?, name))).collect::<Vec<_>>()
        });
        cx.spawn(async move |view, cx| {
            let found = work.await;
            let _ = view.update(cx, |view, _| {
                // Пока читали, клиента могли сменить.
                if view.hand.reel.client != client {
                    return;
                }
                view.hand.reel.lengths.extend(found.into_iter().map(|(length, name)| (name, length)));
            });
        })
        .detach();
    }

    /// Правка дорожек. Инстаграм не примет слишком короткий или длинный ролик, и прежний остаётся.
    fn apply_cut(&mut self, scene: Scene, cx: &mut Context<Self>) -> bool {
        let (total, most) = (scene.duration_ms(), max_ms(scene.format));
        if total < 3_000 || total > most {
            let seconds = format!("{:.1}", total as f32 / 1000.0).replace('.', ",");
            self.notice = Some(format!("Ролик стал бы {seconds} с, а нужно от 3 до {}", most / 1000));
            cx.notify();
            return false;
        }
        self.change_scene(false, |old| *old = scene, cx)
    }

    /// Мышь нажата на дорожке. `true` — взяли кусок, фразу или музыку, это не метка.
    pub fn grab_part(&mut self, row: &str, x: f32, width: f32, cx: &mut Context<Self>) -> bool {
        if !self.can_cut() {
            return false;
        }
        self.finish_writing(cx);
        let Some(base) = self.hand_scene() else { return false };
        let total = base.duration_ms().max(1);
        let at = |ms: u64| ms as f32 / total as f32 * width;
        let grip = |from: u64, to: u64| {
            let (left, right) = (at(from), at(to));
            (left..right).contains(&x).then(|| {
                if x - left < EDGE.min((right - left) / 3.0) {
                    Grip::Left
                } else if right - x < EDGE.min((right - left) / 3.0) {
                    Grip::Right
                } else {
                    Grip::Body
                }
            })
        };
        let found = match row {
            "video" => {
                let starts = starts(&base);
                let clips = base.clips.iter().enumerate();
                let mut found = clips.filter_map(|(i, clip)| {
                    Some((Part::Clip(i), grip(starts[i], starts[i] + clip.length_ms())?))
                });
                found.next()
            }
            "subtitles" => {
                let lines = base.subtitles.iter().enumerate();
                let mut found =
                    lines.filter_map(|(i, line)| Some((Part::Line(i), grip(line.from_ms, line.to_ms)?)));
                found.next()
            }
            _ => base.music.is_some().then_some((Part::Music, Grip::Body)),
        };
        let Some((part, grip)) = found else {
            self.hand.reel.picked = None;
            return false;
        };
        self.load_lengths(cx);
        let ms_per_px = total as f32 / width;
        self.hand.reel.drag = Some(Drag { part, grip, base, from: x, now: x, ms_per_px, is_moving: false });
        true
    }

    pub fn move_part(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.hand.reel.drag else { return };
        drag.now = x;
        drag.is_moving |= (x - drag.from).abs() > 4.0;
        cx.notify();
    }

    /// Мышь отпущена: клик выбирает, протягивание правит. Отдаёт место клика, чтобы туда встал курсор.
    pub fn drop_part(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<f32> {
        let drag = self.hand.reel.drag.take()?;
        cx.notify();
        if !drag.is_moving {
            self.pick_part(Some(drag.part), window, cx);
            return Some(drag.from);
        }
        let (scene, kept) = dragged(&drag, &self.hand.reel.lengths);
        // После перестановки кусок выбран на новом месте.
        let part = match (drag.part, drag.grip) {
            (Part::Clip(i), Grip::Body) => kept.iter().position(|old| *old == Some(i)).map(Part::Clip),
            _ => Some(drag.part),
        };
        if self.apply_cut(scene, cx) {
            self.pick_part(part, window, cx);
        }
        None
    }

    pub fn pick_part(&mut self, part: Option<Part>, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_writing(cx);
        self.hand.reel.picked = part;
        window.focus(&self.focus, cx);
        if let Some(Part::Line(line)) = part {
            self.open_words(line, window, cx);
        }
        cx.notify();
    }

    fn open_words(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.hand_scene().and_then(|scene| Some(scene.subtitles.get(line)?.text.clone()))
        else {
            return;
        };
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 3).default_value(text));
        let listen = cx.subscribe_in(&input, window, |view, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => {
                view.save_words(cx);
                window.focus(&view.focus, cx);
            }
            InputEvent::Blur => view.save_words(cx),
            _ => {}
        });
        self.hand.reel.words = Some(Words { line, input, _listen: listen });
    }

    /// Набранное в поле фразы ложится на ролик; пустая фраза уходит.
    fn save_words(&mut self, cx: &mut Context<Self>) {
        let Some(words) = &self.hand.reel.words else { return };
        let (line, text) = (words.line, words.input.read(cx).value().trim().to_owned());
        let Some(mut scene) = self.hand_scene() else { return };
        if scene.subtitles.get(line).is_none_or(|old| old.text == text) {
            return;
        }
        if text.is_empty() {
            scene.subtitles.remove(line);
            self.hand.reel.picked = None;
            self.hand.reel.words = None;
        } else {
            scene.subtitles[line].text = text;
        }
        self.apply_cut(scene, cx);
    }

    pub fn finish_words(&mut self, cx: &mut Context<Self>) {
        self.save_words(cx);
        self.hand.reel.words = None;
    }

    pub fn split_clip(&mut self, cx: &mut Context<Self>) {
        if !self.can_cut() {
            return cx.propagate();
        }
        self.finish_writing(cx);
        let (Some(scene), Some(built), Some(player)) =
            (self.hand_scene(), self.scene(), self.player.as_ref())
        else {
            return;
        };
        let at = cut::moment(&built.clips, &scene.clips, player.read(cx).position_ms());
        match cut::split(&scene.clips, at) {
            Some((clips, kept)) => {
                let scene = cut::recut(&scene, clips, &kept);
                self.apply_cut(scene, cx);
                self.hand.reel.picked = None;
            }
            None => {
                self.notice = Some("Здесь не разрезать: кусок вышел бы короче 0,3 с".into());
                cx.notify();
            }
        }
    }

    pub fn remove_part(&mut self, cx: &mut Context<Self>) {
        if !self.can_cut() {
            return;
        }
        let Some(mut scene) = self.hand_scene() else { return };
        match self.hand.reel.picked {
            Some(Part::Clip(i)) if i < scene.clips.len() && scene.clips.len() > 1 => {
                let mut clips = scene.clips.clone();
                clips.remove(i);
                let kept: Vec<_> = (0..scene.clips.len()).filter(|j| *j != i).map(Some).collect();
                scene = cut::recut(&scene, clips, &kept);
            }
            Some(Part::Line(i)) if i < scene.subtitles.len() => {
                scene.subtitles.remove(i);
            }
            _ => return,
        }
        self.hand.reel.words = None;
        if self.apply_cut(scene, cx) {
            self.hand.reel.picked = None;
        }
    }

    /// Ставит файл из библиотеки в конец ролика: видео целиком, сколько влезет, снимок на три секунды.
    pub fn add_clip(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(chat) = self.chat() else { return };
        let (id, client, store) = (chat.id, chat.client_id, hub(cx).store.clone());
        let file = name.clone();
        let work = cx.background_spawn(async move {
            if kind(&file) == Some(Kind::Picture) {
                return anyhow::Ok(None);
            }
            Ok(Some(media::probe(&store.file(client, &file)?)?.duration_ms))
        });
        cx.spawn(async move |view, cx| {
            let found = work.await;
            let _ = view.update(cx, |view, cx| {
                if view.chat().is_none_or(|chat| chat.id != id) || !view.can_cut() {
                    return;
                }
                let (Some(scene), Ok(length)) = (view.hand_scene(), found) else {
                    view.notice = Some("Этот файл не открылся".into());
                    return cx.notify();
                };
                view.hand.reel.lengths.insert(name.clone(), length);
                let room = max_ms(scene.format).saturating_sub(scene.duration_ms());
                let to_ms = length.unwrap_or(STILL_MS).min(room);
                if to_ms < MIN_MS {
                    view.notice = Some("Ролик уже предельной длины".into());
                    return cx.notify();
                }
                let mut clips = scene.clips.clone();
                clips.push(Clip { file: name, to_ms, ..Clip::default() });
                let kept: Vec<_> = (0..scene.clips.len()).map(Some).chain([None]).collect();
                let scene = cut::recut(&scene, clips, &kept);
                view.apply_cut(scene, cx);
            });
        })
        .detach();
    }

    fn style(&mut self, edit: impl FnOnce(&mut SubtitleStyle), cx: &mut Context<Self>) {
        self.save_words(cx);
        let Some(mut scene) = self.hand_scene() else { return };
        edit(&mut scene.subtitle_style);
        self.apply_cut(scene, cx);
    }

    fn volume(&mut self, by: f32, cx: &mut Context<Self>) {
        let Some(mut scene) = self.hand_scene() else { return };
        if let Some(Music { volume, .. }) = &mut scene.music {
            *volume = ((*volume + by) * 10.0).round().clamp(0.0, 15.0) / 10.0;
        }
        self.apply_cut(scene, cx);
    }

    /// Субтитр на кадре взяли мышью: выбирается фраза, дальше тянут вверх и вниз.
    pub fn grab_subtitle(&mut self, y: f32, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(scene), Some(built), Some(player)) = (self.hand_scene(), self.scene(), self.player.clone())
        else {
            return;
        };
        player.update(cx, |player, cx| player.pause(cx));
        let at = cut::moment(&built.clips, &scene.clips, player.read(cx).position_ms());
        let line = scene.subtitles.iter().position(|line| (line.from_ms..line.to_ms).contains(&at));
        self.save_field(cx);
        self.pick_part(line.map(Part::Line), window, cx);
        self.hand.reel.lift = Some((y, y));
    }

    pub fn lift_subtitle(&mut self, y: f32, cx: &mut Context<Self>) -> bool {
        let Some((_, now)) = &mut self.hand.reel.lift else { return false };
        *now = y;
        cx.notify();
        true
    }

    /// Куда уехала рамка субтитра, пока его тянут.
    pub fn lifted(&self, mut layers: Vec<Layer>) -> Vec<Layer> {
        if let Some((from, now)) = self.hand.reel.lift {
            for layer in layers.iter_mut().filter(|layer| layer.from_ms.is_some()) {
                layer.y += now - from;
            }
        }
        layers
    }

    pub fn drop_subtitle(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((from, now)) = self.hand.reel.lift.take() else { return false };
        if (now - from).abs() > 0.005 {
            let format = self.hand_scene().map(|scene| scene.format).unwrap_or_default();
            let (top, bottom, _) = render::safe(format);
            self.style(|style| style.y = (style.y + now - from).clamp(top, 1.0 - bottom), cx);
        }
        cx.notify();
        true
    }

    /// Панель над дорожками: разрезать, убрать, добавить, а у фразы и музыки — их настройки.
    pub fn cut_bar(&self, bottom: f32, cx: &mut Context<Self>) -> Option<Div> {
        let scene = self.hand_scene().filter(|_| self.can_cut())?;
        let c = colors(cx);
        let picked = self.hand.reel.picked;
        let can_remove = match picked {
            Some(Part::Clip(_)) => scene.clips.len() > 1,
            Some(Part::Line(_)) => true,
            _ => false,
        };
        let mut bar = ui::menu(cx)
            .flex_row()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(px(4.0))
            .min_w_0()
            .text_size(px(13.0))
            .child(
                ui::quiet("split", "Разрезать · S", cx)
                    .on_click(cx.listener(|view, _, _, cx| view.split_clip(cx))),
            )
            .child(
                ui::quiet("remove-part", "Удалить", cx)
                    .when(!can_remove, |button| button.opacity(0.4))
                    .on_click(cx.listener(|view, _, _, cx| view.remove_part(cx))),
            )
            .child(
                ui::quiet("add-clip", "+ Кусок", cx)
                    .on_click(cx.listener(|view, _, window, cx| view.open_picker(Pick::Clip, window, cx))),
            );
        if let (Some(Part::Line(_)), Some(words)) = (picked, &self.hand.reel.words) {
            let style = &scene.subtitle_style;
            let font = FONTS.iter().position(|font| *font == style.font).unwrap_or(0);
            let next = FONTS[(font + 1) % FONTS.len()];
            let size = (style.size * 1000.0).round();
            bar = bar
                .child(
                    div()
                        .w(px(220.0))
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(c.border)
                        .child(Textarea::new(&words.input).aria_label("Слова фразы").appearance(false)),
                )
                .child(ui::quiet("sub-font", style.font.clone(), cx).on_click(
                    cx.listener(move |view, _, _, cx| view.style(|style| style.font = next.into(), cx)),
                ))
                .child(ui::quiet("sub-smaller", "−", cx).on_click(cx.listener(|view, _, _, cx| {
                    view.style(|style| style.size = (style.size - 0.005).max(0.03), cx);
                })))
                .child(ui::text(format!("{size:.0}")))
                .child(ui::quiet("sub-bigger", "+", cx).on_click(cx.listener(|view, _, _, cx| {
                    view.style(|style| style.size = (style.size + 0.005).min(0.15), cx);
                })))
                .children(COLORS.into_iter().enumerate().map(|(i, color)| {
                    let fill = render::rgb(color).map_or(0, |[r, g, b]| u32::from_be_bytes([0, r, g, b]));
                    div()
                        .id(("sub-color", i))
                        .size(px(18.0))
                        .rounded_full()
                        .bg(gpui::rgb(fill))
                        .border_2()
                        .border_color(if style.color == color { c.ink } else { c.border })
                        .cursor_pointer()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.style(|style| style.color = color.into(), cx);
                        }))
                }))
                .child(
                    ui::quiet("sub-box", "Плашка", cx)
                        .when(style.box_color.is_some(), |button| button.bg(c.track))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.style(
                                |style| {
                                    // Под тёмными буквами плашка светлая, иначе тёмная.
                                    let plate = if style.color == COLORS[1] { COLORS[0] } else { COLORS[1] };
                                    style.box_color = style.box_color.is_none().then(|| plate.to_owned());
                                },
                                cx,
                            );
                        })),
                )
                .child(
                    ui::quiet("sub-pop", "Поп", cx).when(style.pop, |button| button.bg(c.track)).on_click(
                        cx.listener(|view, _, _, cx| view.style(|style| style.pop = !style.pop, cx)),
                    ),
                );
        }
        if let (Some(Part::Music), Some(music)) = (picked, &scene.music) {
            bar = bar
                .child(div().pl(px(8.0)).child(ui::text("Громкость")))
                .child(
                    ui::quiet("quieter", "−", cx)
                        .on_click(cx.listener(|view, _, _, cx| view.volume(-0.1, cx))),
                )
                .child(ui::text(format!("{:.0}%", music.volume * 100.0)))
                .child(
                    ui::quiet("louder", "+", cx).on_click(cx.listener(|view, _, _, cx| view.volume(0.1, cx))),
                );
        }
        // Надпись стоит над панелью: кнопки под мышью не должны сдвигаться, пока ролик собирается.
        let busy = self.is_assembling().then(|| {
            ui::menu(cx)
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(10.0))
                .text_size(px(13.0))
                .text_color(c.dim)
                .child(ui::spinner(14.0, cx))
                .child(ui::text("Собираю ролик…"))
        });
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(bottom + 46.0))
                .px(px(8.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .children(busy)
                .child(bar),
        )
    }

    /// Клик по кадру мимо субтитра снимает выбор и не ставит метку.
    pub fn drop_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.hand.reel.picked.is_none() {
            return false;
        }
        self.pick_part(None, window, cx);
        true
    }

    pub fn picked_part(&self) -> Option<Part> {
        self.hand.reel.picked
    }
}
