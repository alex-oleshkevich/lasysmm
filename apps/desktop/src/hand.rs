use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, RenderImage,
    ScrollEvent, Subscription, Window, actions, deferred, div, img, prelude::*, px, uniform_list,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use image::{DynamicImage, Frame, RgbaImage};
use lasysmm_core::cut;
use lasysmm_core::hand::{self, AbortHandle, Shift};
use lasysmm_core::library::{Kind, kind, make_poster};
use lasysmm_core::model::{Align, Format, Layer, Scene, Slide, Text};
use lasysmm_core::render::{self, FONTS, MAX_SLIDES};

mod reel;

pub use reel::Part;

use crate::app::{Place, Workspace};
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

actions!(
    hand,
    [
        Left, Right, Up, Down, FarLeft, FarRight, FarUp, FarDown, Remove, Double, Undo, Redo, NewText,
        MarkIt, Write, Split
    ]
);

const PANEL_W: f32 = 600.0;
/// Столько свежих снимков показывает выбор фото.
const ACROSS: usize = 4;
const PANEL_H: f32 = 44.0;
/// Ближе этого, в точках экрана, текст прилипает.
const SNAP: f32 = 6.0;
const COLORS: [&str; 4] = ["#ffffff", "#1c1e20", "#ffe14a", "#d9553f"];
const GUIDE: u32 = 0xe0407a;

/// Всё, что человек сейчас держит руками на кадре.
#[derive(Default)]
pub struct Hand {
    /// Выделенный текст: кадр и имя слоя.
    picked: Option<(usize, String)>,
    writing: Option<Writing>,
    crop: Option<Crop>,
    drag: Option<Drag>,
    /// Картинки для показа, пока настоящая версия не собрана.
    parts: Option<Parts>,
    /// Больше не показываются: видеопамять отдаётся на следующей отрисовке.
    old: Vec<Arc<RenderImage>>,
    is_picking_font: bool,
    picker: Option<Pick>,
    /// Выбран кадр на ленте, а не на самом кадре: Del удаляет его.
    pub is_strip: bool,
    pub reel: reel::Reel,
    working: HashMap<i64, Working>,
    turn: u64,
    /// Чат и версия, к которым относится отмена.
    of: Option<(i64, u32)>,
    past: Vec<Step>,
    future: Vec<Step>,
}

struct Step {
    scene: Scene,
    /// Как вернуть кадры на места, если они менялись.
    shift: Option<Shift>,
}

/// Куда пойдёт снимок из библиотеки.
#[derive(Clone, Copy)]
pub enum Pick {
    Add,
    /// Кусок ролика: видео или снимок.
    Clip,
    Replace(usize),
}

struct Working {
    turn: u64,
    from: u32,
    scene: Scene,
    /// Меняются сами кадры: какой показать, когда соберутся.
    then: Option<usize>,
    shift: Option<Shift>,
    /// Это отмена: обратный шаг лежит в `future`.
    is_back: bool,
    /// Обрывает сборку, которую заменила следующая правка.
    abort: Option<AbortHandle>,
}

struct Writing {
    /// Пусто у нового текста: пока в нём нет слов, его нет и на кадре.
    id: Option<String>,
    input: Entity<TextareaState>,
    _listen: Subscription,
}

struct Crop {
    slide: Slide,
    zoom: Entity<SliderState>,
    shade: Entity<SliderState>,
    /// Где держат фото и где была середина, когда его взяли.
    held: Option<((f32, f32), (f32, f32))>,
    /// Номер загрузки: опоздавшая от прежнего открытия не подменит фото.
    seq: u64,
    _listen: [Subscription; 2],
}

#[derive(Clone, Copy, PartialEq)]
enum Pull {
    Move,
    Width,
    Size,
}

struct Drag {
    kind: Pull,
    from: (f32, f32),
    now: (f32, f32),
    text: Text,
    layer: Layer,
    is_moving: bool,
    seq: u64,
}

struct Parts {
    under: Option<Arc<RenderImage>>,
    over: Option<Arc<RenderImage>>,
    /// Середина текста, с которой сняты картинки.
    center: (f32, f32),
}

/// Где встанет текст и какие направляющие при этом показать.
struct Placed {
    text: Text,
    layer: Layer,
    guide_x: Option<f32>,
    guide_y: Option<f32>,
}

impl Hand {
    fn forget_parts(&mut self) {
        if let Some(parts) = self.parts.take() {
            self.old.extend(parts.under.into_iter().chain(parts.over));
        }
    }

    pub fn is_building(&self) -> bool {
        !self.working.is_empty()
    }

    pub fn is_held(&self) -> bool {
        self.picked.is_some()
            || self.writing.is_some()
            || self.crop.is_some()
            || self.drag.is_some()
            || self.picker.is_some()
            || self.reel.is_dragging()
    }

    pub fn let_go(&mut self) {
        self.picked = None;
        self.writing = None;
        self.crop = None;
        self.drag = None;
        self.is_picking_font = false;
        self.picker = None;
        self.is_strip = false;
        self.reel.let_go();
        self.forget_parts();
    }
}

// GPUI читает байты как BGRA.
fn picture(mut pixels: RgbaImage) -> Arc<RenderImage> {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(pixels)]))
}

fn layer_of(text: &Text, format: Format) -> Layer {
    render::place(text, format, &mut String::new())
}

fn center(layer: &Layer) -> (f32, f32) {
    (layer.x + layer.w / 2.0, layer.y + layer.h / 2.0)
}

fn free_id(slide: &Slide) -> String {
    (1..)
        .map(|n| format!("text-{n}"))
        .find(|id| slide.texts.iter().all(|text| text.id != *id))
        .unwrap_or_default()
}

/// Прилипает к середине кадра и краям безопасной зоны.
fn snap(at: f32, half: f32, edges: (f32, f32), near: f32) -> (f32, Option<f32>) {
    let places = [(0.5, 0.5), (edges.0 + half, edges.0), (edges.1 - half, edges.1)];
    places
        .into_iter()
        .find(|(place, _)| (at - place).abs() <= near)
        .map_or((at, None), |(place, line)| (place, Some(line)))
}

impl Workspace {
    /// Руками правят только готовый кадр, и не тогда, когда над ним работает агент.
    fn is_reshaping(&self) -> bool {
        let is_moved = |shift: &Shift| !shift.moves.is_empty();
        self.working().is_some_and(|working| working.shift.as_ref().is_some_and(is_moved))
    }

    /// Пока кадры переставляются, номера на экране ещё прежние: править нельзя.
    pub fn can_hand(&self) -> bool {
        self.can_edit() && self.scene().is_some_and(|scene| !scene.is_video())
    }

    fn can_edit(&self) -> bool {
        !self.is_reshaping() && self.chat().is_some_and(|chat| !chat.busy && chat.version.is_some())
    }

    pub fn is_assembling(&self) -> bool {
        matches!(self.place, Place::Chat(id) if self.hand.working.contains_key(&id))
    }

    /// Сборка той версии, что сейчас на экране.
    fn working(&self) -> Option<&Working> {
        let chat = self.chat()?;
        self.hand.working.get(&chat.id).filter(|working| Some(working.from) == chat.version)
    }

    /// Кадр с ещё не собранными правками.
    fn hand_scene(&self) -> Option<Scene> {
        let mut scene =
            self.working().map(|working| working.scene.clone()).or_else(|| self.scene().cloned())?;
        scene.part_ids();
        Some(scene)
    }

    /// Пока версия собирается, рамки стоят по новым местам, а не по прежним.
    pub fn hand_layers(&self) -> Option<Vec<Layer>> {
        // Прежняя сборка с повторными `id` даёт рамки, по которым кадры не различить.
        let scene = match self.working() {
            Some(working) => working.scene.clone(),
            None => {
                let built = self.scene().filter(|scene| !scene.is_video())?;
                let mut fixed = built.clone();
                fixed.part_ids();
                (fixed != *built).then_some(fixed)?
            }
        };
        let slide = scene.slides.get(self.slide)?;
        let texts = slide.texts.iter().filter(|text| !text.text.trim().is_empty());
        Some(texts.map(|text| Layer { slide: self.slide as u32, ..layer_of(text, scene.format) }).collect())
    }

    fn picked(&self) -> Option<(Scene, Text)> {
        let (slide, id) = self.hand.picked.as_ref().filter(|(slide, _)| *slide == self.slide)?;
        let scene = self.hand_scene()?;
        let text = scene.slides.get(*slide)?.texts.iter().find(|text| text.id == *id)?.clone();
        Some((scene, text))
    }

    pub fn is_picked(&self, id: &str) -> bool {
        self.hand.picked.as_ref().is_some_and(|(slide, picked)| *slide == self.slide && picked == id)
    }

    fn change(&mut self, edit: impl FnOnce(&mut Slide), cx: &mut Context<Self>) {
        let at = self.slide;
        self.change_scene(
            false,
            |scene| {
                if let Some(slide) = scene.slides.get_mut(at) {
                    edit(slide);
                }
            },
            cx,
        );
    }

    /// `is_moved`: кадры поменялись местами. Две копии выглядят так же, а их метки едут.
    fn change_scene(
        &mut self,
        is_moved: bool,
        edit: impl FnOnce(&mut Scene),
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_edit() {
            return false;
        }
        let (Some(before), Some(chat)) = (self.hand_scene(), self.chat()) else { return false };
        let of = (chat.id, chat.version.unwrap_or(1));
        let mut after = before.clone();
        edit(&mut after);
        if after == before && !is_moved {
            return false;
        }
        if self.hand.of != Some(of) {
            self.hand.of = Some(of);
            self.hand.past.clear();
        }
        self.hand.past.push(Step { scene: before, shift: None });
        self.hand.future.clear();
        self.assemble(after, cx);
        true
    }

    /// Меняет сами кадры: `to` — куда переезжает каждый прежний, после сборки показывается кадр `then`.
    fn reshape(
        &mut self,
        then: usize,
        to: impl Fn(usize) -> Option<usize>,
        edit: impl FnOnce(&mut Vec<Slide>),
        cx: &mut Context<Self>,
    ) {
        self.save_field(cx);
        // Под тем же номером окажется другой кадр.
        self.saved = None;
        let count = self.hand_scene().map_or(0, |scene| scene.slides.len());
        let shift = Shift { moves: (0..count).map(to).collect(), restore: Vec::new() };
        let is_moved = shift.moves.iter().enumerate().any(|(i, to)| *to != Some(i));
        if !self.settle_hand(cx) || !self.change_scene(is_moved, |scene| edit(&mut scene.slides), cx) {
            return;
        }
        let Some(id) = self.chat().map(|chat| chat.id) else { return };
        if let Some(working) = self.hand.working.get_mut(&id) {
            if let Some(step) = self.hand.past.last_mut() {
                step.shift = Some(shift.back(working.scene.slides.len()));
            }
            (working.then, working.shift) = (Some(then), Some(shift));
        }
    }

    pub fn duplicate_slide(&mut self, i: usize, cx: &mut Context<Self>) {
        let count = self.hand_scene().map_or(0, |scene| scene.slides.len());
        if i >= count || count >= MAX_SLIDES {
            return;
        }
        self.reshape(
            i + 1,
            |j| Some(j + usize::from(j > i)),
            |slides| {
                if let Some(slide) = slides.get(i).cloned() {
                    slides.insert(i + 1, slide);
                }
            },
            cx,
        );
    }

    /// В карусели остаётся не меньше двух кадров: меньше Инстаграм не примет.
    pub fn remove_slide(&mut self, i: usize, cx: &mut Context<Self>) {
        let count = self.hand_scene().map_or(0, |scene| scene.slides.len());
        if i >= count || count <= 2 {
            return;
        }
        self.reshape(
            i.min(count - 2),
            |j| (j != i).then(|| j - usize::from(j > i)),
            |slides| {
                slides.remove(i);
            },
            cx,
        );
    }

    pub fn move_slide(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let count = self.hand_scene().map_or(0, |scene| scene.slides.len());
        if from == to || from >= count || to >= count {
            return;
        }
        let mut order: Vec<usize> = (0..count).collect();
        let moved = order.remove(from);
        order.insert(to, moved);
        self.reshape(
            to,
            |j| order.iter().position(|old| *old == j),
            |slides| {
                let slide = slides.remove(from);
                slides.insert(to, slide);
            },
            cx,
        );
    }

    /// Открывает снимки из библиотеки клиента.
    pub fn open_picker(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        self.save_field(cx);
        let is_ready = if matches!(pick, Pick::Clip) {
            // Ролик правят и пока прежняя правка собирается.
            self.finish_writing(cx);
            self.can_cut()
        } else {
            self.settle_hand(cx) && self.can_hand()
        };
        if !is_ready {
            return;
        }
        if matches!(pick, Pick::Clip) {
            self.draw_posters(cx);
        }
        self.hand.picker = Some(pick);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Кадры роликов для выбора: пока в «Библиотеку» не заходили, их может не быть.
    fn draw_posters(&self, cx: &mut Context<Self>) {
        let Some(chat) = self.chat() else { return };
        let (client, store) = (chat.client_id, hub(cx).store.clone());
        let work = cx.background_spawn(async move {
            for name in store.files(client).into_iter().filter(|name| kind(name) == Some(Kind::Video)) {
                if let Err(error) = make_poster(&store, client, &name) {
                    tracing::warn!(error = format!("{error:#}"), name, "миниатюра");
                }
            }
        });
        cx.spawn(async move |view, cx| {
            work.await;
            let _ = view.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn pick_photo(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(pick) = self.hand.picker.take() else { return };
        if matches!(pick, Pick::Clip) {
            return self.add_clip(name, cx);
        }
        let photo = Slide { image: Some(name), ..Slide::default() };
        match pick {
            Pick::Clip => {}
            Pick::Add => {
                let count = self.hand_scene().map_or(0, |scene| scene.slides.len());
                self.reshape(
                    count,
                    Some,
                    |slides| {
                        if slides.len() < MAX_SLIDES {
                            slides.push(photo);
                        }
                    },
                    cx,
                );
            }
            // Новое фото ложится по середине и без увеличения, тексты и затемнение остаются.
            Pick::Replace(i) => self.reshape(
                i,
                Some,
                |slides| {
                    if let Some(slide) = slides.get_mut(i) {
                        *slide = Slide {
                            image: photo.image,
                            focus_x: photo.focus_x,
                            focus_y: photo.focus_y,
                            zoom: photo.zoom,
                            ..slide.clone()
                        };
                    }
                },
                cx,
            ),
        }
        cx.notify();
    }

    pub fn photo_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let is_clip = matches!(self.hand.picker?, Pick::Clip);
        let client = self.chat()?.client_id;
        let store = hub(cx).store.clone();
        let c = colors(cx);
        let names = store
            .files(client)
            .into_iter()
            .filter(|name| kind(name) == Some(Kind::Picture) || (is_clip && kind(name) == Some(Kind::Video)));
        let names: Vec<String> = names.collect();
        let (is_empty, rows) = (names.is_empty(), names.len().div_ceil(ACROSS));
        // Рисуются только видимые ряды: снимков в библиотеке могут быть сотни.
        let photos = uniform_list(
            "photos",
            rows,
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                let store = hub(cx).store.clone();
                range
                    .map(|row| {
                        let tiles: Vec<_> = names
                            .iter()
                            .enumerate()
                            .skip(row * ACROSS)
                            .take(ACROSS)
                            .filter_map(|(i, name)| {
                                let tile = ui::tile(client, name, 96.0, &store, cx)?;
                                // Кадр ролика не отличить от фото без значка.
                                let tile = tile.relative().when(kind(name) == Some(Kind::Video), |tile| {
                                    let play = ui::icon("play", 18.0, gpui::white());
                                    tile.child(div().absolute().left(px(6.0)).bottom(px(6.0)).child(play))
                                });
                                let name = name.clone();
                                Some(
                                    ui::menu_item(("photo", i), name.clone(), cx)
                                        .p(px(3.0))
                                        .child(tile)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.pick_photo(name.clone(), cx)
                                        })),
                                )
                            })
                            .collect();
                        div().flex().gap(px(4.0)).pb(px(4.0)).children(tiles)
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .h(px(rows.min(3) as f32 * 106.0));
        let panel = ui::menu(cx)
            .w(px(452.0))
            .p(px(12.0))
            .gap(px(10.0))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(ui::text(if is_clip {
                "Видео и фото из библиотеки"
            } else {
                "Фото из библиотеки"
            })))
            .when(is_empty, |panel| {
                panel.child(div().text_color(c.dim).child(ui::text("В библиотеке клиента пока пусто")))
            })
            .child(photos)
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                view.hand.picker = None;
                cx.notify();
            }));
        let place = div().absolute().top(px(60.0)).left_0().right_0().flex().justify_center().child(panel);
        Some(deferred(place).with_priority(3).into_any_element())
    }

    fn change_text(&mut self, edit: impl FnOnce(&mut Text), cx: &mut Context<Self>) {
        let Some((_, id)) = self.hand.picked.clone() else { return };
        self.change(
            |slide| {
                if let Some(text) = slide.texts.iter_mut().find(|text| text.id == id) {
                    edit(text);
                }
            },
            cx,
        );
    }

    /// Собирает новую версию. Следующая правка отменяет эту сборку и берёт обе.
    fn assemble(&mut self, scene: Scene, cx: &mut Context<Self>) {
        let Some(chat) = self.chat() else { return };
        let (id, client, from) = (chat.id, chat.client_id, chat.version.unwrap_or(1));
        let store = hub(cx).store.clone();
        let dir = store.new_build(id);
        self.hand.turn += 1;
        let turn = self.hand.turn;
        let working = Working { turn, from, scene, then: None, shift: None, is_back: false, abort: None };
        if let Some(abort) = self.hand.working.insert(id, working).and_then(|old| old.abort) {
            abort.abort();
        }
        self.notice = None;
        // Согласие выйти без прежней правки на новую не переходит.
        self.is_closing = false;
        self.close_warning = None;
        cx.spawn(async move |view, cx| {
            // Удержанная стрелка не должна запускать сборку на каждый повтор.
            cx.background_executor().timer(Duration::from_millis(150)).await;
            let work = view.update(cx, |view, _| {
                let latest = view.hand.working.get(&id).filter(|working| working.turn == turn)?;
                let count = latest.scene.slides.len();
                let order = latest.shift.as_ref().map_or_else(Vec::new, |shift| shift.back(count).moves);
                let scene = latest.scene.clone();
                let build = hand::assemble(store.clone(), client, (id, from), scene, order, dir.clone());
                if let Some(latest) = view.hand.working.get_mut(&id) {
                    latest.abort = Some(build.abort_handle());
                }
                Some(build)
            });
            let Ok(Some(work)) = work else { return };
            let built = work.await;
            let _ = view.update(cx, |view, cx| {
                if view.hand.working.get(&id).is_none_or(|working| working.turn != turn) {
                    let _ = std::fs::remove_dir_all(&dir);
                    return;
                }
                let Some(Working { then, shift, is_back, .. }) = view.hand.working.remove(&id) else {
                    return;
                };
                view.is_closing = false;
                view.close_warning = None;
                // Открытая метка помнит номер в списке, а он сейчас сдвинется.
                if shift.is_some() && view.chat().is_some_and(|chat| chat.id == id) {
                    view.save_field(cx);
                }
                let built = built.map_err(anyhow::Error::from).and_then(|scene| scene);
                // Открытая метка ролика помнит время прежней сборки.
                let is_shown = view.chat().is_some_and(|chat| chat.id == id && chat.version == Some(from));
                let old = view.scene().filter(|_| is_shown).map(|scene| scene.clips.clone());
                let new = built.as_ref().ok().map(|scene| scene.clips.clone());
                let done =
                    built.and_then(|scene| hand::commit(&store, id, from, scene, &dir, shift.as_ref()));
                if done.is_ok()
                    && let (Some(old), Some(new), Some(field)) = (old, new, &mut view.field)
                    && old != new
                {
                    cut::move_mark(&mut field.mark, &old, &new);
                    // Кусок убрали: поле без времени на дорожке не показать, слова сохраняются сразу.
                    if field.mark.at_ms.is_none() {
                        view.save_field(cx);
                    }
                }
                match done {
                    Ok((n, gone)) => {
                        if view.hand.of == Some((id, from)) {
                            view.hand.of = Some((id, n));
                            // Отмена вернёт метки убранного кадра.
                            let steps = if is_back { &mut view.hand.future } else { &mut view.hand.past };
                            if let Some(shift) = steps.last_mut().and_then(|step| step.shift.as_mut()) {
                                shift.restore = gone;
                            }
                        }
                        if let Some(slide) = then.filter(|_| view.chat().is_some_and(|chat| chat.id == id)) {
                            // Выбор в ленте остаётся: повторное Del убирает следующий кадр.
                            let is_strip = view.hand.is_strip;
                            view.hand.let_go();
                            view.hand.is_strip = is_strip;
                            view.slide = slide;
                        }
                    }
                    Err(error) => {
                        view.notice = Some(format!("Правка не сохранилась: {error}"));
                        if view.hand.of == Some((id, from)) {
                            view.hand.of = None;
                        }
                        let _ = std::fs::remove_dir_all(&dir);
                    }
                }
                if view.chat().is_some_and(|chat| chat.id == id)
                    && view.hand.drag.is_none()
                    && view.hand.crop.is_none()
                {
                    view.hand.forget_parts();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn can_undo(&self) -> bool {
        let now = self.chat().map(|chat| (chat.id, chat.version.unwrap_or(1)));
        self.can_edit() && self.hand.of.is_some() && self.hand.of == now
    }

    fn step_history(&mut self, is_back: bool, cx: &mut Context<Self>) {
        if !self.can_undo() {
            return;
        }
        // Набранное и кадрирование сначала ложатся на кадр: отмена не должна их потерять.
        self.save_field(cx);
        self.finish_writing(cx);
        if self.hand.crop.is_some() {
            self.finish_crop(cx);
        }
        let Some(now) = self.hand_scene() else { return };
        let hand = &mut self.hand;
        let (from, to) =
            if is_back { (&mut hand.past, &mut hand.future) } else { (&mut hand.future, &mut hand.past) };
        let Some(Step { scene, shift }) = from.pop() else { return };
        hand.reel.let_go();
        let count = scene.slides.len();
        to.push(Step { scene: now, shift: shift.as_ref().map(|shift| shift.back(count)) });
        self.assemble(scene, cx);
        let Some(id) = self.chat().map(|chat| chat.id) else { return };
        if let Some(working) = self.hand.working.get_mut(&id) {
            working.is_back = is_back;
            working.then = shift.is_some().then(|| self.slide.min(count.saturating_sub(1)));
            working.shift = shift;
        }
    }

    /// Кнопки отмены рядом с выбором версии.
    pub fn undo_buttons(&self, cx: &mut Context<Self>) -> Option<Div> {
        (self.can_edit() || self.is_reshaping()).then(|| {
            let button = |name: &'static str,
                          label: &'static str,
                          is_on: bool,
                          is_back: bool,
                          cx: &mut Context<Self>| {
                ui::square_button(name, name, label, cx)
                    .when(!is_on, |button| button.opacity(0.4))
                    .on_click(cx.listener(move |view, _, _, cx| view.step_history(is_back, cx)))
            };
            let is_here = self.can_undo();
            div()
                .flex()
                .gap(px(6.0))
                .child(button("undo", "Отменить правку", is_here && !self.hand.past.is_empty(), true, cx))
                .child(button("redo", "Вернуть правку", is_here && !self.hand.future.is_empty(), false, cx))
        })
    }

    /// Клик по нашему слою. `false` — руками сейчас не правят, это метка.
    pub fn touch_layer(
        &mut self,
        id: &str,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if id == "subtitles" && self.can_cut() {
            let at = self.share(event.position);
            self.grab_subtitle(at.1, window, cx);
            return true;
        }
        if !self.can_hand() || self.hand.crop.is_some() {
            return false;
        }
        self.save_field(cx);
        self.finish_writing(cx);
        window.focus(&self.focus, cx);
        self.hand.is_strip = false;
        self.hand.picked = Some((self.slide, id.to_owned()));
        if event.click_count >= 2 {
            self.start_writing(Some(id.to_owned()), window, cx);
        } else {
            self.grab(Pull::Move, self.share(event.position), cx);
        }
        cx.notify();
        true
    }

    fn grab(&mut self, kind: Pull, from: (f32, f32), cx: &mut Context<Self>) {
        let Some((scene, text)) = self.picked() else { return };
        let layer = layer_of(&text, scene.format);
        self.hand.is_picking_font = false;
        self.hand.drag =
            Some(Drag { kind, from, now: from, text, layer, is_moving: false, seq: self.hand.turn });
        cx.notify();
    }

    /// Клик мимо слоёв. `false` — это метка на фото.
    pub fn touch_frame(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.hand.is_strip = false;
        if self.drop_pick(window, cx) {
            return true;
        }
        let at = self.share(event.position);
        if let Some(crop) = &mut self.hand.crop {
            crop.held = Some((at, (crop.slide.focus_x, crop.slide.focus_y)));
            return true;
        }
        if self.hand.writing.is_some() || self.hand.picked.is_some() {
            self.finish_writing(cx);
            self.hand.picked = None;
            window.focus(&self.focus, cx);
            cx.notify();
            return true;
        }
        let has_photo = self
            .hand_scene()
            .is_some_and(|scene| scene.slides.get(self.slide).is_some_and(|slide| slide.image.is_some()));
        if event.click_count == 2 && self.can_hand() {
            // Первый клик успел открыть пустое поле метки.
            self.save_field(cx);
            if has_photo {
                self.start_crop(window, cx);
            } else {
                self.open_picker(Pick::Replace(self.slide), window, cx);
            }
            return true;
        }
        false
    }

    /// Где окажется текст, если отпустить мышь сейчас. Размеры — кадра на экране.
    fn placed(&self, width: f32, height: f32) -> Option<Placed> {
        let drag = self.hand.drag.as_ref()?;
        let format = self.scene()?.format;
        let mut text = drag.text.clone();
        let (cx, cy) = center(&drag.layer);
        let (mut guide_x, mut guide_y) = (None, None);
        match drag.kind {
            Pull::Move => {
                let (top, bottom, side) = render::safe(format);
                let x = cx + drag.now.0 - drag.from.0;
                let y = cy + drag.now.1 - drag.from.1;
                let (x, line_x) = snap(x, drag.layer.w / 2.0, (side, 1.0 - side), SNAP / width);
                let (y, line_y) = snap(y, drag.layer.h / 2.0, (top, 1.0 - bottom), SNAP / height);
                (text.x, text.y) = (x, y);
                (guide_x, guide_y) = (line_x, line_y);
            }
            Pull::Width => text.width = (2.0 * (drag.now.0 - cx).abs()).clamp(0.1, 1.0),
            Pull::Size => {
                let far = |at: (f32, f32)| ((at.0 - cx) * width).hypot((at.1 - cy) * height);
                text.size = (text.size * far(drag.now) / far(drag.from).max(1.0)).clamp(0.015, 0.4);
            }
        }
        let layer = layer_of(&text, format);
        Some(Placed { text, layer, guide_x, guide_y })
    }

    pub fn hand_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let at = self.share(event.position);
        if self.hand.crop.is_some() {
            self.pan(at, cx);
            return;
        }
        if self.lift_subtitle(at.1, cx) {
            return;
        }
        let bounds = self.picture.get();
        let Some(drag) = &mut self.hand.drag else { return };
        drag.now = at;
        let moved = ((at.0 - drag.from.0) * f32::from(bounds.size.width))
            .hypot((at.1 - drag.from.1) * f32::from(bounds.size.height));
        if !drag.is_moving && moved > 3.0 {
            drag.is_moving = true;
            if drag.kind == Pull::Move {
                self.cut_out(cx);
            }
        }
        cx.notify();
    }

    pub fn hand_up(&mut self, cx: &mut Context<Self>) {
        if let Some(crop) = &mut self.hand.crop {
            crop.held = None;
            return;
        }
        if self.drop_subtitle(cx) {
            return;
        }
        let bounds = self.picture.get();
        let placed = self.placed(f32::from(bounds.size.width), f32::from(bounds.size.height));
        let Some(drag) = self.hand.drag.take() else { return };
        if let Some(placed) = placed.filter(|_| drag.is_moving) {
            let text = placed.text;
            self.change_text(move |old| *old = text, cx);
        }
        if !self.is_assembling() {
            self.hand.forget_parts();
        }
        cx.notify();
    }

    /// Кадр без взятого текста и сам текст: пока тянут, они двигаются по отдельности.
    fn cut_out(&mut self, cx: &mut Context<Self>) {
        let (Some((scene, text)), Some(chat)) = (self.picked(), self.chat()) else { return };
        let (Some(slide), client) = (scene.slides.get(self.slide).cloned(), chat.client_id) else { return };
        let (store, format) = (hub(cx).store.clone(), scene.format);
        let at = center(&layer_of(&text, format));
        self.hand.turn += 1;
        let seq = self.hand.turn;
        if let Some(drag) = &mut self.hand.drag {
            drag.seq = seq;
        }
        let work = cx.background_spawn(async move {
            let under = render::without(&slide, format, &text.id, &|name| store.file(client, name))?;
            let over = render::lettering(&[text], format)?;
            anyhow::Ok((picture(DynamicImage::ImageRgb8(under).into_rgba8()), picture(over)))
        });
        cx.spawn(async move |view, cx| {
            let Ok((under, over)) = work.await else { return };
            let _ = view.update(cx, |view, cx| {
                if view.hand.drag.as_ref().is_some_and(|drag| drag.seq == seq) {
                    view.hand.forget_parts();
                    view.hand.parts = Some(Parts { under: Some(under), over: Some(over), center: at });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn start_writing(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.picked().filter(|_| id.is_some()).map(|(_, text)| text.text).unwrap_or_default();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("Текст")
                .default_value(was)
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let listen = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                view.finish_writing(cx);
                window.focus(&view.focus, cx);
            }
        });
        self.hand.drag = None;
        self.hand.writing = Some(Writing { id, input, _listen: listen });
        cx.notify();
    }

    /// Перед тем, что заберёт кадр: набранное дописывается, а незаконченная сборка не даёт идти дальше.
    pub fn settle_hand(&mut self, cx: &mut Context<Self>) -> bool {
        self.finish_writing(cx);
        if !self.is_assembling() {
            // Кадрирование и выделение не переезжают на другой кадр или версию.
            self.hand.let_go();
            return true;
        }
        self.notice = Some("Кадр ещё собирается. Повторите через секунду".into());
        cx.notify();
        false
    }

    /// Пустые слова прежний текст не стирают: для этого есть «Удалить».
    pub fn finish_writing(&mut self, cx: &mut Context<Self>) {
        self.finish_words(cx);
        let Some(writing) = self.hand.writing.take() else { return };
        let words = writing.input.read(cx).value().trim().to_owned();
        cx.notify();
        if words.is_empty() {
            return;
        }
        match writing.id {
            Some(id) => {
                self.hand.picked = Some((self.slide, id));
                self.change_text(|text| text.text = words, cx);
            }
            None => {
                let Some(slide) = self.hand_scene().and_then(|scene| scene.slides.get(self.slide).cloned())
                else {
                    return;
                };
                let id = free_id(&slide);
                let color = if slide.image.is_some() { COLORS[0] } else { COLORS[1] };
                let text =
                    Text { id: id.clone(), text: words, y: 0.5, color: color.into(), ..Text::default() };
                self.hand.picked = Some((self.slide, id));
                self.change(|slide| slide.texts.push(text), cx);
            }
        }
    }

    fn start_crop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(scene), Some(chat)) = (self.hand_scene(), self.chat()) else { return };
        let Some(slide) = scene.slides.get(self.slide).cloned() else { return };
        let Some(name) = slide.image.clone() else { return };
        let (client, format) = (chat.client_id, scene.format);
        let state = |min: f32, max: f32, value: f32, cx: &mut Context<Self>| {
            cx.new(|_| SliderState::new().min(min).max(max).step(0.01).default_value(value))
        };
        let zoom = state(1.0, 6.0, slide.zoom.clamp(1.0, 6.0), cx);
        let shade = state(0.0, 0.8, slide.shade.clamp(0.0, 0.8), cx);
        let listen = [
            cx.subscribe(&zoom, |view, _, event: &SliderEvent, cx| {
                if let (Some(crop), SliderEvent::Change(SliderValue::Single(value))) =
                    (&mut view.hand.crop, event)
                {
                    crop.slide.zoom = *value;
                    cx.notify();
                }
            }),
            cx.subscribe(&shade, |view, _, event: &SliderEvent, cx| {
                if let (Some(crop), SliderEvent::Change(SliderValue::Single(value))) =
                    (&mut view.hand.crop, event)
                {
                    crop.slide.shade = *value;
                    cx.notify();
                }
            }),
        ];
        self.hand.picked = None;
        self.hand.forget_parts();
        self.hand.turn += 1;
        let seq = self.hand.turn;
        self.hand.crop = Some(Crop { slide: slide.clone(), zoom, shade, held: None, seq, _listen: listen });
        window.focus(&self.focus, cx);
        let store = hub(cx).store.clone();
        let work = cx.background_spawn(async move {
            let photo = render::open(&store.file(client, &name)?)?.thumbnail(2000, 2000);
            let over = render::lettering(&slide.texts, format)?;
            anyhow::Ok((picture(photo.into_rgba8()), picture(over)))
        });
        cx.spawn(async move |view, cx| {
            let done = work.await;
            let _ = view.update(cx, |view, cx| {
                if view.hand.crop.as_ref().is_none_or(|crop| crop.seq != seq) {
                    return;
                }
                match done {
                    Ok((under, over)) => {
                        view.hand.forget_parts();
                        view.hand.parts =
                            Some(Parts { under: Some(under), over: Some(over), center: (0.5, 0.5) });
                    }
                    Err(error) => {
                        view.hand.crop = None;
                        view.notice = Some(format!("Фото не открылось: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Размер фото в долях кадра при текущем масштабе, как его вырежет сборка.
    fn crop_size(&self) -> Option<(f32, f32)> {
        let crop = self.hand.crop.as_ref()?;
        let under = self.hand.parts.as_ref()?.under.as_ref()?.size(0);
        let (width, height) = self.scene()?.format.size();
        let (sw, sh) = (under.width.0 as f32, under.height.0 as f32);
        let scale = (width as f32 / sw).max(height as f32 / sh) * crop.slide.zoom.clamp(1.0, 6.0);
        Some((sw * scale / width as f32, sh * scale / height as f32))
    }

    fn pan(&mut self, at: (f32, f32), cx: &mut Context<Self>) {
        let Some((w, h)) = self.crop_size() else { return };
        let Some(crop) = &mut self.hand.crop else { return };
        let Some((from, focus)) = crop.held else { return };
        // Середина не уходит дальше, чем кадр может сдвинуться по фото.
        let moved = |focus: f32, shift: f32, size: f32| {
            let half = 0.5 / size;
            (focus - shift / size).clamp(half.min(0.5), (1.0 - half).max(0.5))
        };
        crop.slide.focus_x = moved(focus.0, at.0 - from.0, w);
        crop.slide.focus_y = moved(focus.1, at.1 - from.1, h);
        cx.notify();
    }

    pub fn crop_wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(crop) = &mut self.hand.crop else { return };
        let turned = f32::from(event.delta.pixel_delta(px(20.0)).y);
        crop.slide.zoom = (crop.slide.zoom * (turned / 600.0).exp()).clamp(1.0, 6.0);
        let value = crop.slide.zoom;
        crop.zoom.update(cx, |state, cx| state.set_value(value, window, cx));
        cx.stop_propagation();
        cx.notify();
    }

    fn finish_crop(&mut self, cx: &mut Context<Self>) {
        let Some(crop) = self.hand.crop.take() else { return };
        let new = crop.slide;
        self.change(
            |slide| {
                (slide.focus_x, slide.focus_y, slide.zoom, slide.shade) =
                    (new.focus_x, new.focus_y, new.zoom, new.shade);
            },
            cx,
        );
        if !self.is_assembling() {
            self.hand.forget_parts();
        }
        cx.notify();
    }

    /// Esc: сначала закрывается самое верхнее.
    pub fn hand_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let hand = &mut self.hand;
        // Выбор в ленте снимается вместе со всем: после Esc клавиша Del кадр не убирает.
        hand.is_strip = false;
        let is_closed = std::mem::take(&mut hand.is_picking_font)
            || hand.picker.take().is_some()
            || hand.writing.take().is_some()
            || hand.drag.take().is_some()
            || hand.crop.take().is_some()
            || hand.picked.take().is_some()
            || hand.reel.picked.take().is_some();
        hand.reel.let_go();
        if !is_closed {
            return false;
        }
        if hand.crop.is_none() {
            hand.forget_parts();
        }
        window.focus(&self.focus, cx);
        true
    }

    /// Отдаёт видеопамять картинок, которые уже не показываются.
    pub fn hand_tidy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for old in std::mem::take(&mut self.hand.old) {
            cx.drop_image(old, Some(window));
        }
    }

    /// Поверх кадра: заготовки, пока тянут, рамка выделенного, панель и поле.
    pub fn hand_over(&self, width: f32, height: f32, room_w: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut over = Vec::new();
        if let Some(crop) = &self.hand.crop {
            over.extend(self.cropping(crop, width, height));
            return over;
        }
        let placed =
            self.placed(width, height).filter(|_| self.hand.drag.as_ref().is_some_and(|drag| drag.is_moving));
        if let Some(parts) = &self.hand.parts {
            let at = placed.as_ref().map_or_else(
                || self.picked().map(|(s, t)| center(&layer_of(&t, s.format))),
                |p| Some(center(&p.layer)),
            );
            let at = at.unwrap_or(parts.center);
            over.extend(
                parts
                    .under
                    .clone()
                    .map(|under| img(under).absolute().inset_0().size_full().into_any_element()),
            );
            over.extend(parts.over.clone().map(|text| {
                img(text)
                    .absolute()
                    .left(px((at.0 - parts.center.0) * width))
                    .top(px((at.1 - parts.center.1) * height))
                    .w(px(width))
                    .h(px(height))
                    .into_any_element()
            }));
        }
        let Some((scene, text)) = self.picked() else {
            over.extend(self.writing_box(None, width, height, cx));
            return over;
        };
        let layer = placed.as_ref().map_or_else(|| layer_of(&text, scene.format), |p| p.layer.clone());
        if let Some(placed) = &placed {
            over.extend(guides(placed, scene.format, width, height));
        }
        if self.hand.writing.is_some() {
            over.extend(self.writing_box(Some(&layer), width, height, cx));
            return over;
        }
        over.push(self.frame_of(&layer, width, height, cx));
        if placed.is_none() {
            over.push(self.text_panel(&text, &layer, width, height, room_w, cx));
        }
        over
    }

    fn cropping(&self, crop: &Crop, width: f32, height: f32) -> Vec<AnyElement> {
        let Some(parts) = &self.hand.parts else { return Vec::new() };
        let (Some((w, h)), Some(under), Some(text)) =
            (self.crop_size(), parts.under.clone(), parts.over.clone())
        else {
            return Vec::new();
        };
        // Начало вырезаемого прямоугольника в долях фото, как в сборке.
        let from = |focus: f32, size: f32| (focus - 0.5 / size).clamp(0.0, (1.0 - 1.0 / size).max(0.0));
        let photo = img(under)
            .absolute()
            .left(px(-from(crop.slide.focus_x, w) * w * width))
            .top(px(-from(crop.slide.focus_y, h) * h * height))
            .w(px(w * width))
            .h(px(h * height));
        let line = || div().absolute().bg(gpui::rgba(0xffffff99));
        let thirds = [1.0, 2.0].into_iter().flat_map(|n| {
            [
                line().left(px(width * n / 3.0)).top_0().w(px(1.0)).h(px(height)),
                line().top(px(height * n / 3.0)).left_0().h(px(1.0)).w(px(width)),
            ]
        });
        let all = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .cursor_grab()
            .child(photo)
            .child(div().absolute().inset_0().bg(gpui::black().opacity(crop.slide.shade)))
            .child(img(text).absolute().inset_0().size_full())
            .children(thirds);
        vec![all.into_any_element()]
    }

    /// Ползунки кадрирования над нижними кнопками.
    pub fn crop_bar(&self, bottom: f32, cx: &mut Context<Self>) -> Option<Div> {
        let crop = self.hand.crop.as_ref()?;
        let c = colors(cx);
        let slider = |label: &'static str, state: &Entity<SliderState>, value: f32| {
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(ui::text(label))
                .child(div().w(px(110.0)).child(Slider::new(state).accessibility_label(label)))
                .child(
                    div()
                        .w(px(44.0))
                        .whitespace_nowrap()
                        .text_color(c.dim)
                        .child(ui::text(format!("{:.0}%", value * 100.0))),
                )
        };
        let bar = ui::menu(cx)
            .flex_row()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap_x(px(18.0))
            .gap_y(px(6.0))
            .min_w_0()
            .px(px(14.0))
            .shadow_md()
            .text_size(px(13.0))
            .child(slider("Масштаб", &crop.zoom, crop.slide.zoom))
            .child(slider("Затемнение", &crop.shade, crop.slide.shade))
            .child(ui::quiet("crop-replace", "Заменить фото", cx).on_click(
                cx.listener(|view, _, window, cx| view.open_picker(Pick::Replace(view.slide), window, cx)),
            ))
            .child(
                ui::outlined("crop-done", "Готово", cx)
                    .on_click(cx.listener(|view, _, _, cx| view.finish_crop(cx))),
            );
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(bottom + 46.0))
                .px(px(8.0))
                .flex()
                .justify_center()
                .child(bar),
        )
    }

    fn writing_box(
        &self,
        layer: Option<&Layer>,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let writing = self.hand.writing.as_ref()?;
        let c = colors(cx);
        let (at, top, wide) = layer.map_or((0.5, 0.45, 0.8), |layer| (center(layer).0, layer.y, layer.w));
        let wide = (wide * width).clamp(240.0_f32.min(width), width);
        let left = (at * width - wide / 2.0).clamp(0.0, width - wide);
        let field = div()
            .occlude()
            .absolute()
            .left(px(left))
            .top(px(top * height))
            .w(px(wide))
            // Прежние буквы кадра не выглядывают из-под поля.
            .min_h(px(layer.map_or(0.0, |layer| layer.h * height)))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(8.0))
            .bg(c.paper)
            .border_1()
            .border_color(c.ink)
            .shadow_md()
            .cursor_text()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(Textarea::new(&writing.input).aria_label("Текст на кадре").appearance(false));
        Some(deferred(field).with_priority(2).into_any_element())
    }

    /// Рамка с ручками: бока меняют ширину, углы — размер.
    fn frame_of(&self, layer: &Layer, width: f32, height: f32, cx: &mut Context<Self>) -> AnyElement {
        let (w, h) = (layer.w * width, layer.h * height);
        let handles = [
            (0.0, 0.0, Pull::Size),
            (w, 0.0, Pull::Size),
            (0.0, h, Pull::Size),
            (w, h, Pull::Size),
            (0.0, h / 2.0, Pull::Width),
            (w, h / 2.0, Pull::Width),
        ];
        let handles = handles.into_iter().enumerate().map(|(i, (x, y, kind))| {
            div()
                .id(("handle", i))
                .absolute()
                .left(px(x - 5.0))
                .top(px(y - 5.0))
                .size(px(10.0))
                .rounded(px(2.0))
                .bg(gpui::white())
                .border_1()
                .border_color(gpui::rgb(0x1c1e20))
                .map(|handle| match kind {
                    Pull::Width => handle.cursor_ew_resize(),
                    _ => handle.cursor_pointer(),
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        view.grab(kind, view.share(event.position), cx);
                    }),
                )
        });
        div()
            .absolute()
            .left(px(layer.x * width))
            .top(px(layer.y * height))
            .w(px(w))
            .h(px(h))
            .cursor_move()
            .border_1()
            .border_color(gpui::rgb(0x1c1e20))
            .child(div().size_full().border_1().border_color(gpui::white()))
            .children(handles)
            .into_any_element()
    }

    fn text_panel(
        &self,
        text: &Text,
        layer: &Layer,
        width: f32,
        height: f32,
        room_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = colors(cx);
        let panel_w = PANEL_W.min(room_w - 16.0);
        // Над текстом, а у верхнего края — под ним.
        let above = layer.y * height - PANEL_H - 12.0;
        let top = if above > -40.0 { above } else { (layer.y + layer.h) * height + 12.0 };
        let size = text.size;
        let font = text.font.clone();
        let fonts = self.hand.is_picking_font.then(|| {
            let items = FONTS.into_iter().map(|name| {
                ui::menu_item(name, name, cx)
                    .font_family(name)
                    .when(font == name, |item| item.bg(c.stage))
                    .child(ui::text(name))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.hand.is_picking_font = false;
                        view.change_text(|text| text.font = name.into(), cx);
                    }))
            });
            let items = items.collect::<Vec<_>>();
            ui::menu(cx).absolute().top(px(PANEL_H + 2.0)).left_0().w(px(190.0)).children(items)
        });
        let colors_row = COLORS.into_iter().enumerate().map(|(i, color)| {
            let is_on = text.color.eq_ignore_ascii_case(color);
            let fill = render::rgb(color).map_or(0, |[r, g, b]| u32::from_be_bytes([0, r, g, b]));
            div()
                .id(("color", i))
                .size(px(20.0))
                .rounded_full()
                .bg(gpui::rgb(fill))
                .border_2()
                .border_color(if is_on { c.ink } else { c.border })
                .cursor_pointer()
                .on_click(
                    cx.listener(move |view, _, _, cx| view.change_text(|text| text.color = color.into(), cx)),
                )
        });
        let colors_row = colors_row.collect::<Vec<_>>();
        let (align, align_name) = match text.align {
            Align::Left => (Align::Center, "Слева"),
            Align::Center => (Align::Right, "По центру"),
            Align::Right => (Align::Left, "Справа"),
        };
        let has_box = text.box_color.is_some();
        // Плашка контрастна буквам.
        let is_dark = render::rgb(&text.color)
            .is_some_and(|[r, g, b]| 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) < 128_000);
        let box_color = if is_dark { COLORS[0] } else { COLORS[1] };
        let panel = ui::menu(cx)
            .relative()
            .w(px(panel_w))
            .h(px(PANEL_H))
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(8.0))
            .text_size(px(13.0))
            .font_weight(FontWeight::NORMAL)
            .child(
                ui::quiet("font", text.font.clone(), cx)
                    .px(px(6.0))
                    .child(ui::icon("chevron-down", 14.0, c.ink))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.hand.is_picking_font = !view.hand.is_picking_font;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(ui::quiet("smaller", "−", cx).px(px(6.0)).on_click(cx.listener(
                        move |view, _, _, cx| {
                            view.change_text(|text| text.size = (size / 1.1).max(0.015), cx)
                        },
                    )))
                    .child(ui::text(format!("{:.0}", size * 1080.0)))
                    .child(ui::quiet("bigger", "+", cx).px(px(6.0)).on_click(cx.listener(
                        move |view, _, _, cx| view.change_text(|text| text.size = (size * 1.1).min(0.4), cx),
                    ))),
            )
            .child(div().flex().gap(px(4.0)).children(colors_row))
            .child(
                ui::quiet("align", align_name, cx).px(px(6.0)).on_click(
                    cx.listener(move |view, _, _, cx| view.change_text(|text| text.align = align, cx)),
                ),
            )
            .child(
                ui::quiet("box", "Плашка", cx)
                    .px(px(6.0))
                    .when(has_box, |button| button.bg(c.stage))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let new = (!has_box).then(|| box_color.to_owned());
                        view.change_text(|text| text.box_color = new, cx);
                    })),
            )
            .child(
                ui::quiet("mark-text", "Метка", cx)
                    .px(px(6.0))
                    .on_click(cx.listener(|view, _, window, cx| view.mark_picked(window, cx))),
            )
            .child(
                ui::quiet("remove-text", "Удалить", cx)
                    .px(px(6.0))
                    .on_click(cx.listener(|view, _, _, cx| view.remove_picked(cx))),
            )
            .children(fonts);
        deferred(div().absolute().top(px(top)).left(px((width - panel_w) / 2.0)).child(panel))
            .with_priority(2)
            .into_any_element()
    }

    fn mark_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((scene, text)) = self.picked() else { return };
        let layer = layer_of(&text, scene.format);
        self.hand.picked = None;
        self.point(layer.x + layer.w, layer.y, Some(text.id), window, cx);
    }

    fn remove_picked(&mut self, cx: &mut Context<Self>) {
        if self.picked_part().is_some() {
            return self.remove_part(cx);
        }
        let Some((_, text)) = self.picked() else {
            if self.hand.is_strip {
                self.remove_slide(self.slide, cx);
            }
            return;
        };
        self.change(|slide| slide.texts.retain(|other| other.id != text.id), cx);
        self.hand.picked = None;
        cx.notify();
    }

    fn double_picked(&mut self, cx: &mut Context<Self>) {
        let Some((scene, text)) = self.picked() else { return };
        let Some(slide) = scene.slides.get(self.slide) else { return };
        let id = free_id(slide);
        let copy = Text { id: id.clone(), y: (text.y + 0.08).min(1.0), ..text };
        self.change(|slide| slide.texts.push(copy), cx);
        self.hand.picked = Some((self.slide, id));
    }

    fn nudge(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        let Some((scene, text)) = self.picked() else { return cx.propagate() };
        // От видимого места: у края `x` и `y` могут быть дальше него.
        let (at_x, at_y) = center(&layer_of(&text, scene.format));
        self.change_text(|text| (text.x, text.y) = (at_x + x, at_y + y), cx);
    }

    /// Клавиши кадра. Когда нажимать нечего, клавиша идёт дальше.
    pub fn hand_keys<T: InteractiveElement>(&self, page: T, cx: &mut Context<Self>) -> T {
        const STEP: f32 = 0.005;
        const FAR: f32 = 0.025;
        page.on_action(cx.listener(|view, _: &Left, _, cx| view.nudge(-STEP, 0.0, cx)))
            .on_action(cx.listener(|view, _: &Right, _, cx| view.nudge(STEP, 0.0, cx)))
            .on_action(cx.listener(|view, _: &Up, _, cx| view.nudge(0.0, -STEP, cx)))
            .on_action(cx.listener(|view, _: &Down, _, cx| view.nudge(0.0, STEP, cx)))
            .on_action(cx.listener(|view, _: &FarLeft, _, cx| view.nudge(-FAR, 0.0, cx)))
            .on_action(cx.listener(|view, _: &FarRight, _, cx| view.nudge(FAR, 0.0, cx)))
            .on_action(cx.listener(|view, _: &FarUp, _, cx| view.nudge(0.0, -FAR, cx)))
            .on_action(cx.listener(|view, _: &FarDown, _, cx| view.nudge(0.0, FAR, cx)))
            .on_action(cx.listener(|view, _: &Remove, _, cx| view.remove_picked(cx)))
            .on_action(cx.listener(|view, _: &Split, _, cx| view.split_clip(cx)))
            .on_action(cx.listener(|view, _: &Double, _, cx| view.double_picked(cx)))
            .on_action(cx.listener(|view, _: &Undo, _, cx| view.step_history(true, cx)))
            .on_action(cx.listener(|view, _: &Redo, _, cx| view.step_history(false, cx)))
            .on_action(cx.listener(|view, _: &NewText, window, cx| {
                if !view.can_hand() || view.hand.crop.is_some() {
                    return cx.propagate();
                }
                view.save_field(cx);
                view.hand.picked = None;
                view.start_writing(None, window, cx);
            }))
            .on_action(cx.listener(|view, _: &MarkIt, window, cx| view.mark_picked(window, cx)))
            .on_action(cx.listener(|view, _: &Write, window, cx| {
                if view.hand.crop.is_some() {
                    return view.finish_crop(cx);
                }
                match view.picked() {
                    Some((_, text)) => view.start_writing(Some(text.id), window, cx),
                    None => cx.propagate(),
                }
            }))
    }
}

/// Безопасная зона и линии, к которым прилип текст.
fn guides(placed: &Placed, format: Format, width: f32, height: f32) -> Vec<AnyElement> {
    let (top, bottom, side) = render::safe(format);
    let zone = div()
        .absolute()
        .left(px(side * width))
        .top(px(top * height))
        .w(px((1.0 - 2.0 * side) * width))
        .h(px((1.0 - top - bottom) * height))
        .border_1()
        .border_dashed()
        .border_color(gpui::rgba(0xffffffaa));
    let line = || div().absolute().bg(gpui::rgb(GUIDE));
    let x = placed.guide_x.map(|x| line().left(px(x * width)).top_0().w(px(1.0)).h(px(height)));
    let y = placed.guide_y.map(|y| line().top(px(y * height)).left_0().h(px(1.0)).w(px(width)));
    [Some(zone), x, y].into_iter().flatten().map(IntoElement::into_any_element).collect()
}
