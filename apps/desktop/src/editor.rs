use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, ElementId, Entity, FontWeight, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Render, Stateful, Subscription, Window, anchored, canvas,
    deferred, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::window_paddings;
use lasysmm_core::model::{Chat, Format, Layer, Mark, Part, Scene, Status};
use lasysmm_core::render::MAX_SLIDES;

use crate::app::{BAR, Menu, Workspace};
use crate::chat::clock;
use crate::hand::Pick;
use crate::hub::hub;
use crate::release::Download;
use crate::theme::colors;
use crate::timeline::PANEL;
use crate::trace::Spot;
use crate::ui;

pub const FIELD: f32 = 250.0;
const PIN: f32 = 28.0;
const STRIP: f32 = 121.0;
/// Кнопки, две строки подписи и строка комментария под снимком.
const FOOT: f32 = 112.0;
const PENCIL: f32 = 26.0;
const ADD_CAPTION: &str = "Добавить подпись и хештеги";
const ADD_COMMENT: &str = "Добавить комментарий";

/// Открытое поле у точки: метки ещё нет, пока не нажали Enter.
pub struct Field {
    pub mark: Mark,
    pub index: Option<usize>,
    pub input: Entity<InputState>,
    _listen: Subscription,
}

impl Workspace {
    pub fn editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let room = window.viewport_size();
        let shadow = window_paddings(window);
        let room_w = f32::from(room.width - shadow.left - shadow.right) - self.chat_width(window, cx);
        let room_h = f32::from(room.height - shadow.top - shadow.bottom) - BAR;
        let Some(scene) = self.scene().cloned() else { return div().into_any_element() };
        let is_tall = matches!(scene.format, Format::Story | Format::Reel);
        if !scene.is_video() {
            self.show_picture(self.dir(cx).join(format!("{}.jpg", self.slide + 1)), window, cx);
        } else if self.player.is_none() {
            self.show_picture(self.dir(cx).join("cover.jpg"), window, cx);
        } else {
            self.shown = None;
            self.under = None;
        }
        let is_carousel = scene.format == Format::Carousel;
        self.hand_tidy(window, cx);
        self.look_at_agent(cx);

        // Лента карусели стоит между кнопками, а если не помещается — над ними.
        let is_replacing = self.chat().is_some_and(|chat| {
            chat.status == Status::Scheduled && chat.kit.as_ref().map(|kit| kit.version) != chat.version
        });
        // Справа кнопки расписания, слева версия с отменой: берётся широкая сторона.
        let beside = if is_replacing { 432.0 } else { 236.0 };
        let is_crowded = (scene.slides.len() + 1) as f32 * 86.0 / 2.0 + beside > room_w / 2.0;

        // Панель под кадром и низ, на котором стоят кнопки.
        let (panel, bottom) = match (scene.is_video(), is_carousel) {
            (true, _) => (PANEL, PANEL + 9.0),
            (_, true) if is_crowded => (STRIP + 44.0, 9.0),
            (_, true) => (STRIP, (STRIP - 34.0) / 2.0),
            _ => (0.0, 13.0),
        };
        let stage = if is_tall {
            // У ролика над плеером стоит панель правки.
            let below = if scene.is_video() { 124.0 } else { 78.0 };
            let height = (room_h - panel - 31.0 - below).min((room_w - 40.0) * 16.0 / 9.0).max(200.0);
            self.tall_frame(&scene, height * 9.0 / 16.0, height, room_w, cx)
        } else {
            let below = if is_carousel { 24.0 } else { 86.0 };
            let height = (room_h - panel - 26.0 - below - 52.0 - FOOT).min((room_w - 40.0) / 0.8).max(200.0);
            self.post_card(&scene, height * 0.8, height, room_w, cx)
        };

        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(c.stage)
            .flex()
            .flex_col()
            .items_center()
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                view.move_pull(event, window, cx);
                view.hand_move(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.end_pull(window, cx);
                    view.hand_up(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.end_pull(window, cx);
                    view.hand_up(cx);
                }),
            )
            .child(div().flex_1().min_h_0().child(stage))
            .when(is_carousel, |page| page.child(self.strip(&scene, panel, is_crowded, cx)))
            .children(self.player.clone().filter(|_| scene.is_video()).map(|player| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(bottom + 1.0))
                    .flex()
                    .justify_center()
                    // Длинная кнопка замены в тесном окне не оставляет плееру середину.
                    .when(is_replacing && room_w < 660.0, |row| row.right(px(190.0)))
                    .child(self.transport(&player, cx))
            }))
            .children(self.timeline(room_w, cx).filter(|_| scene.is_video()))
            .child(self.versions_menu(cx).bottom(px(bottom)))
            .children(self.release_corner(room_w < 700.0, cx).map(|corner| corner.bottom(px(bottom))))
            .children(self.crop_bar(if is_carousel { panel - 42.0 } else { bottom }, cx))
            .children(self.cut_bar(bottom, cx))
            .children(self.photo_picker(cx))
            .children(self.slide_menu(cx))
            .child(self.agent_layer())
            .into_any_element()
    }

    /// Прежний кадр держится, пока новый не прочитан. Проявляется только другая версия.
    fn show_picture(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown.as_ref() == Some(&path) {
            return;
        }
        let read = ui::read(&path, window, cx);
        if read.is_none() && self.shown.is_some() {
            return;
        }
        let old = self.shown.replace(path.clone());
        self.under = old.filter(|old| matches!(read, Some(Ok(_))) && old.parent() != path.parent());
    }

    fn still(&self) -> Div {
        let still = div().relative().size_full();
        let Some(shown) = self.shown.clone() else { return still };
        let photo = ui::photo(shown.clone()).size_full();
        let Some(under) = self.under.clone() else { return still.child(photo) };
        still.child(ui::photo(under).absolute().inset_0().size_full()).child(photo.with_animation(
            ElementId::Path(shown.into()),
            Animation::new(Duration::from_millis(250)),
            |photo, done| photo.opacity(done),
        ))
    }

    pub fn scene(&self) -> Option<&Scene> {
        let n = self.chat()?.version?;
        self.versions.iter().find(|version| version.n == n).map(|version| &version.scene)
    }

    fn dir(&self, cx: &Context<Self>) -> PathBuf {
        self.chat()
            .map(|chat| hub(cx).store.version_dir(chat.id, chat.version.unwrap_or(1)))
            .unwrap_or_default()
    }

    /// Слои, которые сейчас на экране: у карусели свой кадр, у ролика своё время.
    fn layers(&self, cx: &Context<Self>) -> Vec<Layer> {
        if let Some(layers) = self.hand_layers() {
            return layers;
        }
        let Some(chat) = self.chat() else { return Vec::new() };
        let at = self.player.as_ref().map_or(0, |player| player.read(cx).position_ms());
        let mut layers = hub(cx).store.layers(chat.id, chat.version.unwrap_or(1));
        layers.retain(|layer| {
            layer.slide as usize == self.slide
                && layer.from_ms.is_none_or(|from| from <= at)
                && layer.to_ms.is_none_or(|to| at < to)
        });
        self.lifted(layers)
    }

    fn post_card(&self, scene: &Scene, width: f32, height: f32, room_w: f32, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let Some(chat) = self.chat() else { return div() };
        let Some(client) = &self.client else { return div() };
        let store = hub(cx).store.clone();
        let name = if client.handle.is_empty() { client.name.clone() } else { client.handle.clone() };
        let picture = self.still();
        let count = scene.slides.len();
        let icons = |names: &[&str]| {
            div()
                .w(px(94.0))
                .flex()
                .gap(px(14.0))
                .children(names.iter().map(|name| ui::icon(name, 22.0, c.ink)))
        };
        // В маленьком окне точки налезают на кнопки, номер кадра есть на снимке.
        let dots = (count > 1 && width > 212.0 + 10.0 * count as f32).then(|| {
            div().flex().items_center().gap(px(4.0)).children((0..count).map(|i| {
                let color = if i == self.slide { gpui::rgb(0x2f7fd0).into() } else { c.border };
                div().size(px(6.0)).rounded_full().bg(color)
            }))
        });
        let counter = (count > 1).then(|| {
            div()
                .absolute()
                .top(px(12.0))
                .right(px(12.0))
                .px(px(10.0))
                .py(px(3.0))
                .rounded_full()
                .bg(gpui::rgba(0x000000a6))
                .text_color(gpui::white())
                .text_size(px(13.0))
                .line_height(px(18.0))
                .block_mouse_except_scroll()
                .cursor_text()
                .child(ui::text(format!("{}/{count}", self.slide + 1)))
        });
        let picture = div().relative().size_full().child(picture).children(counter);

        div()
            .relative()
            .mt(px(if count > 1 { 24.0 } else { 26.0 }))
            .w(px(width))
            .flex_none()
            .rounded(px(10.0))
            .border_1()
            .border_color(c.line)
            .bg(c.paper)
            .child(
                div()
                    .h(px(52.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(13.0))
                    .child(ui::avatar(client, &store, 30.0))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::text(name.clone())),
                    )
                    .child(ui::icon("dots", 20.0, c.ink)),
            )
            .child(self.frame(picture.into_any_element(), &self.layers(cx), width, height, room_w, cx))
            .child(
                div()
                    .h(px(FOOT))
                    .px(px(12.0))
                    .pt(px(11.0))
                    .text_size(px(13.0))
                    .line_height(px(18.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(icons(&["heart", "comment", "plane"]))
                            .children(dots)
                            .child(icons(&["bookmark"]).justify_end()),
                    )
                    .child(self.texts(&name, chat, width, cx)),
            )
            .children(self.caption_form(height, cx))
    }

    /// Кадр 9:16 с обвязкой Инстаграма поверх: у Reels она внизу и справа, у сторис сверху.
    fn tall_frame(&self, scene: &Scene, width: f32, height: f32, room_w: f32, cx: &mut Context<Self>) -> Div {
        let (Some(chat), Some(client)) = (self.chat(), &self.client) else { return div() };
        let store = hub(cx).store.clone();
        let white = gpui::white();
        let name = if client.handle.is_empty() { client.name.clone() } else { client.handle.clone() };
        let who = |size: f32| {
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                // Иначе нажатие на имя поставило бы метку на кадр.
                .block_mouse_except_scroll()
                .cursor_text()
                .child(ui::avatar(client, &store, size))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(ui::text(name.clone())))
        };
        let over = div().absolute().inset_0().text_color(white).text_size(px(12.0)).line_height(px(16.0));
        let over = if scene.format == Format::Story {
            over.child(
                div()
                    .h(px(90.0))
                    .bg(shade(false))
                    .px(px(10.0))
                    .pt(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(div().h(px(2.0)).w_full().rounded_full().bg(white.opacity(0.9)))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(who(28.0))
                            .child(ui::icon("close", 20.0, white)),
                    ),
            )
        } else {
            let or = |words: String, empty: &str| if words.is_empty() { empty.to_owned() } else { words };
            let has_caption = !chat.caption.trim().is_empty();
            let caption = or(one_line(&chat.caption), ADD_CAPTION);
            let comment = or(one_line(&chat.comment), ADD_COMMENT);
            over.child(div().absolute().bottom_0().w_full().h(px(height * 0.36)).bg(shade(true)))
                .child(
                    div()
                        .absolute()
                        .left(px(12.0))
                        .right(px(50.0))
                        .bottom(px(16.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(who(24.0))
                        .child(
                            // Промах между строк не должен ставить метку на кадр.
                            div()
                                .block_mouse_except_scroll()
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    self.text_row("caption", Part::Caption, cx)
                                        .child(div().min_w_0().truncate().child(ui::text(caption)))
                                        // Без подписи карандаш лишний: на узком кадре он обрезал бы приглашение.
                                        .children(
                                            has_caption.then(|| ui::icon("pencil", 14.0, white).flex_none()),
                                        ),
                                )
                                .child(
                                    self.text_row("comment", Part::Comment, cx)
                                        .child(div().min_w_0().truncate().child(ui::text(comment))),
                                ),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .right(px(10.0))
                        .bottom(px(22.0))
                        .flex()
                        .flex_col()
                        .gap(px(18.0))
                        .children(
                            ["heart", "comment", "plane", "dots"].map(|name| ui::icon(name, 22.0, white)),
                        ),
                )
        };
        let picture = match &self.player {
            Some(player) if scene.is_video() => player.clone().into_any_element(),
            _ => self.still().into_any_element(),
        };
        let picture = div().relative().size_full().child(picture).child(over);
        div()
            .relative()
            .mt(px(31.0))
            .w(px(width))
            .child(self.frame(picture.into_any_element(), &self.layers(cx), width, height, room_w, cx))
            .children(self.caption_form(height, cx))
    }

    /// Лента кадров карусели. Порядок меняется перетаскиванием.
    fn strip(&self, scene: &Scene, height: f32, is_crowded: bool, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let dir = self.dir(cx);
        let is_busy = self.chat().is_some_and(|chat| chat.busy);
        let saved = match (self.chat(), self.saved) {
            (Some(chat), Some((id, n, Download::Slide(i)))) if chat.id == id && chat.version == Some(n) => {
                Some(i)
            }
            _ => None,
        };
        let slides = (0..scene.slides.len()).map(|i| {
            let picture = dir.join(format!("s{}.jpg", i + 1));
            div()
                .id(("slide", i))
                .p(px(2.0))
                .rounded(px(7.0))
                .border_2()
                .border_color(if i == self.slide { c.ink } else { gpui::transparent_black() })
                .cursor_pointer()
                .child(ui::photo(picture.clone()).w(px(72.0)).h(px(90.0)).rounded(px(4.0)))
                .child(self.trace.measure(Spot::Slide(i)))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.save_field(cx);
                    view.finish_writing(cx);
                    view.hand.let_go();
                    // Иначе Del уйдёт в поле сообщения.
                    window.focus(&view.focus, cx);
                    view.hand.is_strip = true;
                    view.slide = i;
                    cx.notify();
                }))
                .relative()
                .when(saved == Some(i), |slide| {
                    slide.child(
                        div()
                            .absolute()
                            .top(px(6.0))
                            .right(px(6.0))
                            .p(px(2.0))
                            .rounded_full()
                            .bg(c.paper)
                            .child(ui::icon("check", 16.0, c.ok)),
                    )
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        if let Some(n) = view.chat().and_then(|chat| chat.version) {
                            view.menu = Some(Menu::Slide(n, i, event.position));
                        }
                        cx.notify();
                    }),
                )
                .when(!is_busy, |slide| {
                    slide
                        .on_drag(DraggedSlide { from: i, picture }, |dragged, _, _, cx| {
                            let dragged = dragged.clone();
                            cx.new(|_| dragged)
                        })
                        .drag_over::<DraggedSlide>(move |style, _, _, _| style.border_color(c.border))
                        .on_drop(cx.listener(move |view, dragged: &DraggedSlide, _, cx| {
                            view.move_slide(dragged.from, i, cx);
                        }))
                })
        });
        let add = (scene.slides.len() < MAX_SLIDES && self.can_hand()).then(|| {
            div().p(px(4.0)).child(
                ui::quiet("add-slide", "+", cx)
                    .w(px(72.0))
                    .h(px(90.0))
                    .justify_center()
                    .border_1()
                    .border_color(c.border)
                    .text_size(px(22.0))
                    .on_click(cx.listener(|view, _, window, cx| view.open_picker(Pick::Add, window, cx))),
            )
        });
        div().flex_none().w_full().h(px(height)).border_t_1().border_color(c.line).child(
            div()
                .id("strip")
                .size_full()
                .h(px(STRIP - 1.0))
                .overflow_x_scroll()
                .flex()
                .items_center()
                .when(is_crowded, |strip| strip.px(px(20.0)))
                .child(div().flex_none().mx_auto().flex().gap(px(6.0)).children(slides).children(add)),
        )
    }

    /// Меню кадра на ленте, открывается правым кликом.
    fn slide_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Агент мог собрать новую версию, пока меню открыто: её кадры уже другие.
        let Some(Menu::Slide(n, i, at)) = self.menu else { return None };
        if self.chat()?.version != Some(n) {
            return None;
        }
        let item = ui::menu_item("save-slide", "Скачать кадр", cx).child(ui::text("Скачать кадр")).on_click(
            cx.listener(move |view, _, _, cx| {
                view.menu = None;
                view.save_files(n, Download::Slide(i), cx);
                cx.notify();
            }),
        );
        let count = self.scene()?.slides.len();
        let entry = |id: &'static str, label: &'static str| ui::menu_item(id, label, cx).child(label);
        let edits = self.can_hand().then(|| {
            let replace =
                entry("replace-photo", "Заменить фото…").on_click(cx.listener(move |view, _, window, cx| {
                    view.menu = None;
                    view.open_picker(Pick::Replace(i), window, cx);
                }));
            let double = (count < MAX_SLIDES).then(|| {
                entry("double-slide", "Дублировать").on_click(cx.listener(move |view, _, _, cx| {
                    view.menu = None;
                    view.duplicate_slide(i, cx);
                }))
            });
            let left = (i > 0).then(|| {
                entry("slide-left", "Влево").on_click(cx.listener(move |view, _, _, cx| {
                    view.menu = None;
                    view.move_slide(i, i - 1, cx);
                }))
            });
            let right = (i + 1 < count).then(|| {
                entry("slide-right", "Вправо").on_click(cx.listener(move |view, _, _, cx| {
                    view.menu = None;
                    view.move_slide(i, i + 1, cx);
                }))
            });
            let remove = (count > 2).then(|| {
                entry("remove-slide", "Удалить кадр").on_click(cx.listener(move |view, _, _, cx| {
                    view.menu = None;
                    view.remove_slide(i, cx);
                }))
            });
            [Some(replace), double, left, right, remove].into_iter().flatten().collect::<Vec<_>>()
        });
        let menu = ui::menu(cx).children(edits.into_iter().flatten()).child(item).on_mouse_down_out(
            cx.listener(|view, _, _, cx| {
                view.menu = None;
                cx.notify();
            }),
        );
        Some(
            deferred(anchored().position(at).snap_to_window().child(menu))
                .with_priority(1)
                .into_any_element(),
        )
    }

    /// Метка с кадра видна только там, где её поставили.
    pub fn is_here(&self, mark: &Mark, cx: &Context<Self>) -> bool {
        let is_now = self.player.as_ref().is_none_or(|player| {
            let player = player.read(cx);
            !player.is_playing() && mark.at_ms.is_some_and(|at| at.abs_diff(player.position_ms()) < 400)
        });
        is_now && mark.slide.unwrap_or(0) as usize == self.slide
    }

    /// Кадр с нашими слоями, метками и открытым полем. Координаты — доли кадра.
    pub fn frame(
        &self,
        picture: AnyElement,
        layers: &[Layer],
        width: f32,
        height: f32,
        room_w: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let over = self.hand_over(width, height, room_w, cx);
        let bounds = self.picture.clone();
        let marks = &self.draft().marks;
        let marked = |id: &str| {
            marks
                .iter()
                .chain(self.field.iter().map(|field| &field.mark))
                .any(|mark| mark.layer.as_deref() == Some(id) && mark.x.is_some() && self.is_here(mark, cx))
        };
        let boxes = layers
            .iter()
            .enumerate()
            .map(|(i, layer)| {
                let id = layer.id.clone();
                let corner = (layer.x + layer.w, layer.y);
                div()
                    .id(("layer", i))
                    .absolute()
                    .left(px(layer.x * width))
                    .top(px(layer.y * height))
                    .w(px(layer.w * width))
                    .h(px(layer.h * height))
                    .group("layer")
                    .child(
                        // Белая рамка с тёмным краем видна и на светлом снимке, и на тёмном.
                        div()
                            .size_full()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(gpui::rgba(0x00000066))
                            .child(div().size_full().rounded(px(5.0)).border_2().border_color(gpui::white()))
                            .when(!marked(&id) || self.is_picked(&id), |frame| {
                                frame.invisible().group_hover("layer", |style| style.visible())
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if !view.touch_layer(&id, event, window, cx) {
                                view.point(corner.0, corner.1, Some(id.clone()), window, cx);
                            }
                        }),
                    )
            })
            .collect::<Vec<_>>();
        let pins = marks
            .iter()
            .enumerate()
            .filter(|(i, _)| self.field.as_ref().is_none_or(|field| field.index != Some(*i)))
            .filter(|(_, mark)| self.is_here(mark, cx))
            .filter_map(|(i, mark)| {
                let (left, top) = pin_place(mark, width, height)?;
                Some(
                    ui::pin(i + 1)
                        .id(("pin", i))
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                view.reopen(i, window, cx);
                            }),
                        ),
                )
            })
            .collect::<Vec<_>>();
        let sent = self.trace.pins().iter().filter(|pin| self.is_here(&pin.mark, cx)).filter_map(|pin| {
            let (left, top) = pin_place(&pin.mark, width, height)?;
            Some(ui::sent_pin(pin.n, pin.is_done).absolute().left(px(left)).top(px(top)).opacity(pin.alpha))
        });
        let sent = sent.collect::<Vec<_>>();
        let field = self.field.as_ref().and_then(|field| {
            let (left, top) = pin_place(&field.mark, width, height)?;
            let edge = (room_w - width) / 2.0;
            let fits = edge + left + PIN + 8.0 + FIELD < room_w;
            let shift = if fits { PIN + 8.0 } else { -FIELD - 8.0 };
            let n = field.index.unwrap_or(marks.len()) + 1;
            let drop = if field.index.is_none() { -10.0 } else { 0.0 };
            let id = field.input.entity_id();
            Some(
                deferred(
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .child(ui::appear(("new-pin", id), 160, (0.0, drop), ui::pin(n)))
                        .child(div().absolute().top(px(-8.0)).left(px(shift)).child(ui::appear(
                            ("field", id),
                            160,
                            (0.0, 0.0),
                            self.field_box(field, cx),
                        ))),
                )
                .with_priority(2),
            )
        });

        div()
            .relative()
            .w(px(width - 2.0))
            .h(px(height))
            .cursor_crosshair()
            .child(picture)
            .child(
                canvas(move |found, _, _| bounds.set(found), |_, _, _, _| {})
                    .absolute()
                    .inset_0()
                    .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    // Иначе окно заберёт фокус у только что открытого поля.
                    cx.stop_propagation();
                    if !view.touch_frame(event, window, cx) {
                        let (x, y) = view.share(event.position);
                        view.point(x, y, None, window, cx);
                    }
                }),
            )
            .on_scroll(cx.listener(|view, event, window, cx| view.crop_wheel(event, window, cx)))
            .children(self.shimmer(width, height, cx))
            .children(boxes)
            .children(over)
            .children(sent)
            .children(pins)
            .children(field)
    }

    pub fn field_box(&self, field: &Field, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        div()
            .occlude()
            .w(px(FIELD))
            .h(px(44.0))
            .pl(px(8.0))
            .pr(px(6.0))
            .flex()
            .items_center()
            .rounded(px(10.0))
            .bg(c.paper)
            .border_1()
            .border_color(c.line)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div().flex_1().child(Input::new(&field.input).aria_label("Что поменять").appearance(false)),
            )
            .child(ui::round_button("save-mark", "check", "Добавить метку", cx).on_click(cx.listener(
                |view, _, window, cx| {
                    view.save_field(cx);
                    view.composer.update(cx, |input, cx| input.focus(window, cx));
                },
            )))
    }

    pub fn share(&self, position: Point<Pixels>) -> (f32, f32) {
        let bounds = self.picture.get();
        let part = |at: Pixels, from: Pixels, size: Pixels| {
            (f32::from(at - from) / f32::from(size).max(1.0)).clamp(0.0, 1.0)
        };
        (
            part(position.x, bounds.origin.x, bounds.size.width),
            part(position.y, bounds.origin.y, bounds.size.height),
        )
    }

    /// Клик по кадру: останавливает ролик и открывает поле у точки.
    pub fn point(
        &mut self,
        x: f32,
        y: f32,
        layer: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at_ms = self.player.clone().map(|player| {
            player.update(cx, |player, cx| {
                player.pause(cx);
                player.position_ms()
            })
        });
        self.save_field(cx);
        let is_carousel = self.scene().is_some_and(|scene| scene.format == Format::Carousel);
        let slide = is_carousel.then_some(self.slide as u32);
        let mark = Mark { x: Some(x), y: Some(y), at_ms, layer, slide, ..Mark::default() };
        self.open_field(mark, None, window, cx);
    }

    pub fn reopen(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Метка может увести на другой кадр: набранное и кадрирование остаются на своём.
        self.finish_writing(cx);
        self.hand.let_go();
        self.save_field(cx);
        if let Some(mark) = self.draft().marks.get(index).cloned() {
            self.slide = mark.slide.unwrap_or(0) as usize;
            if let (Some(player), Some(at)) = (self.player.clone(), mark.at_ms) {
                player.update(cx, |player, cx| player.seek(at, window, cx));
            }
            self.open_field(mark, Some(index), window, cx);
        }
    }

    pub fn open_field(
        &mut self,
        mark: Mark,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Что поменять").default_value(mark.text.clone())
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let listen = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                hub(cx).agents.watch().typed();
            }
            if let InputEvent::PressEnter { secondary, .. } = event {
                if *secondary {
                    view.send(window, cx);
                } else {
                    view.save_field(cx);
                    view.composer.update(cx, |input, cx| input.focus(window, cx));
                }
            }
        });
        self.field = Some(Field { mark, index, input, _listen: listen });
        cx.notify();
    }

    /// Пустое поле просто исчезает, а у готовой метки остаётся прежний текст.
    pub fn save_field(&mut self, cx: &mut Context<Self>) {
        let Some(field) = self.field.take() else { return };
        let text = field.input.read(cx).value().trim().to_owned();
        if !text.is_empty() {
            self.put_mark(field.index, Mark { text, ..field.mark }, cx);
        }
        cx.notify();
    }

    fn versions_menu(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let Some(chat) = self.chat() else { return div() };
        let current = chat.version.unwrap_or(1);
        let menu = (self.menu == Some(Menu::Versions)).then(|| {
            let items = self.versions.iter().rev().map(|version| {
                let n = version.n;
                let is_on = n == current;
                ui::menu_item(("version", n as usize), format!("Версия {n}"), cx)
                    .items_start()
                    .when(is_on, |item| item.bg(c.stage))
                    .child(div().w(px(18.0)).when(is_on, |slot| slot.child(ui::icon("check", 18.0, c.ink))))
                    .child(
                        div()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(ui::text(format!("Версия {n}"))),
                            )
                            .child(
                                div()
                                    .max_w(px(260.0))
                                    .truncate()
                                    .text_size(px(13.0))
                                    .text_color(c.dim)
                                    .child(ui::text(version.note.clone())),
                            ),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| view.set_version(n, cx)))
            });
            deferred(
                ui::menu(cx)
                    .id("versions-menu")
                    .absolute()
                    .bottom(px(42.0))
                    .left_0()
                    .min_w(px(210.0))
                    .max_h(px(420.0))
                    .overflow_y_scroll()
                    .children(items)
                    .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                        // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                        cx.stop_propagation();
                        view.menu = None;
                        cx.notify();
                    })),
            )
            .with_priority(1)
        });
        let button = ui::outlined("versions", format!("Версия {current}"), cx)
            .child(ui::icon("chevron-down", 16.0, c.ink))
            .on_click(cx.listener(|view, _, _, cx| {
                view.menu = if view.menu == Some(Menu::Versions) { None } else { Some(Menu::Versions) };
                cx.notify();
            }));
        div()
            .absolute()
            .left(px(20.0))
            .flex()
            .gap(px(8.0))
            .children(menu)
            .child(button)
            .children(self.undo_buttons(cx))
    }

    pub fn transport(&self, player: &Entity<crate::player::PlayerView>, cx: &mut Context<Self>) -> Div {
        let (is_playing, at, length) = {
            let player = player.read(cx);
            (player.is_playing(), player.position_ms(), player.duration_ms())
        };
        let name = if is_playing { "pause" } else { "play" };
        let toggled = player.clone();
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .text_size(px(13.0))
            .child(ui::round_button("play", name, if is_playing { "Пауза" } else { "Пуск" }, cx).on_click(
                cx.listener(move |_, _, window, cx| {
                    toggled.update(cx, |player, cx| player.toggle(window, cx));
                }),
            ))
            .child(ui::text(format!("{} / {}", clock(at), clock(length))).named("play-time"))
    }
}

fn pin_place(mark: &Mark, width: f32, height: f32) -> Option<(f32, f32)> {
    // Остриё капли — левый нижний угол, у края кадра капля не вылезает за окно.
    let left = (mark.x? * width).min(width - 8.0);
    let top = (mark.y? * height - PIN).max(-PIN / 2.0);
    Some(if mark.layer.is_some() { (left - PIN / 2.0, top + PIN / 2.0) } else { (left, top) })
}

impl Workspace {
    /// Подпись и первый комментарий под снимком: клик открывает правку на своём поле.
    fn texts(&self, name: &str, chat: &Chat, width: f32, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        // Две строки по 13 пикселей: дальше «ещё», как в ленте.
        let room = ((width - 24.0 - PENCIL) / 7.3 * 2.0) as usize;
        let room = room.saturating_sub(name.chars().count() + 17).max(16);
        let caption = match one_line(&chat.caption) {
            words if words.is_empty() => div().text_color(c.dim).child(ui::text(ADD_CAPTION)),
            words => caption(name, &words, room, cx),
        };
        let comment = match one_line(&chat.comment) {
            words if words.is_empty() => div().text_color(c.dim).child(ui::text(ADD_COMMENT)),
            words => {
                div().child(ui::text(format!("{name} {words}")).highlights([(0..name.len(), semibold())]))
            }
        };
        div()
            .mt(px(9.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                self.text_row("caption", Part::Caption, cx)
                    .child(div().flex_1().min_w_0().max_h(px(36.0)).overflow_hidden().child(caption))
                    .child(ui::icon("pencil", 16.0, c.dim).flex_none().mt(px(1.0))),
            )
            .child(self.text_row("comment", Part::Comment, cx).child(comment.flex_1().min_w_0().truncate()))
    }

    fn text_row(&self, id: &'static str, part: Part, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .gap(px(PENCIL - 16.0))
            .cursor_pointer()
            .relative()
            .child(self.trace.measure(Spot::Words(part)))
            .on_click(cx.listener(move |view, _, window, cx| view.open_caption(part, window, cx)))
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn semibold() -> gpui::HighlightStyle {
    gpui::HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() }
}

fn caption(name: &str, words: &str, room: usize, cx: &Context<Workspace>) -> Div {
    let c = colors(cx);
    let short: String = words.chars().take(room).collect();
    let is_cut = short.len() < words.len();
    let shown = if is_cut {
        format!("{}… ", short.rsplit_once(' ').map_or(short.as_str(), |(start, _)| start))
    } else {
        short
    };
    let line = format!("{name} {shown}{}", if is_cut { "ещё" } else { "" });
    let tail = line.len() - if is_cut { "ещё".len() } else { 0 };
    let styled = ui::text(line.clone()).highlights([
        (0..name.len(), semibold()),
        (tail..line.len(), gpui::HighlightStyle { color: Some(c.dim), ..Default::default() }),
    ]);
    div().child(styled)
}

fn shade(is_bottom: bool) -> gpui::Background {
    let dark = gpui::rgba(0x00000099);
    let none = gpui::rgba(0x00000000);
    let angle = if is_bottom { 0.0 } else { 180.0 };
    gpui::linear_gradient(angle, gpui::linear_color_stop(dark, 0.0), gpui::linear_color_stop(none, 1.0))
}

#[derive(Clone)]
struct DraggedSlide {
    from: usize,
    picture: PathBuf,
}

impl Render for DraggedSlide {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::photo(self.picture.clone()).w(px(72.0)).h(px(90.0)).rounded(px(4.0)).opacity(0.85)
    }
}
