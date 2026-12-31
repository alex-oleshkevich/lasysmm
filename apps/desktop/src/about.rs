use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, ImageSource, Subscription, Window, deferred, div,
    prelude::*, px, rems,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use lasysmm_core::about;
use lasysmm_core::memory::{Field, Hold};
use lasysmm_core::model::Message;

use crate::app::{Menu, Place, Workspace};
use crate::hub::hub;
use crate::theme::colors;
use crate::{trace, ui};

/// Открытая правка документа. `base` — что было в файле, когда её начали.
pub struct AboutEdit {
    client_id: i64,
    base: String,
    pub input: Entity<TextareaState>,
    _listen: Subscription,
    _hold: Hold,
}

impl Workspace {
    pub fn about_page(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.about_doc(false, cx))
            .children(self.notice.clone().map(|notice| {
                div().flex_none().px(px(24.0)).py(px(12.0)).text_color(colors(cx).bad).child(ui::text(notice))
            }))
            .into_any_element()
    }

    /// Справа от названия: «⋯», а видимой кнопкой только то, без чего дальше не пойти.
    /// Второе значение — сколько места они занимают, чтобы не лечь на текст.
    fn about_tools(&self, in_chat: bool, cx: &mut Context<Self>) -> (Div, f32) {
        let row = div().flex().items_center().gap(px(8.0));
        let Some(client) = &self.client else { return (row, 0.0) };
        let (id, folder) = (client.id, client.folder.clone());
        let about_chat = self.about_chat();
        let talk = about_chat.filter(|_| !in_chat).map(|chat| chat.id);
        let is_busy = about_chat.is_some_and(|chat| chat.busy);
        let is_studied = about_chat.is_some();
        let is_there = folder.is_dir();
        let mut items: Vec<AnyElement> = Vec::new();
        // Нажатие на «Готово» уже сохраняет документ уходом из поля.
        if is_there && self.about_edit.is_some() {
            let done = ui::quiet("about-done", "Готово", cx)
                .on_click(cx.listener(|view, _, _, cx| view.save_about(cx)));
            return (row.child(done), 80.0);
        }
        let (mut row, mut width) = (row, 0.0);
        if !is_there {
            row = row.child(
                ui::quiet("about-moved", "Указать папку", cx)
                    .on_click(cx.listener(move |view, _, window, cx| view.ask_moved(id, window, cx))),
            );
        } else {
            if !is_studied {
                row = row.child(
                    ui::quiet("about-study", "Изучить", cx)
                        .on_click(cx.listener(|view, _, window, cx| view.study_again(window, cx))),
                );
                width += 90.0;
            }
            items.push(
                ui::menu_item("about-edit", "Править", cx)
                    .child(ui::text("Править"))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.menu = None;
                        view.edit_about(window, cx);
                    }))
                    .into_any_element(),
            );
            if is_studied && !is_busy {
                items.push(
                    ui::menu_item("about-again", "Изучить заново", cx)
                        .child(ui::text("Изучить заново"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.menu = None;
                            view.study_again(window, cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        if let Some(chat) = talk {
            items.push(
                ui::menu_item("about-chat", "Разговор", cx)
                    .child(ui::text("Разговор"))
                    .on_click(cx.listener(move |view, _, window, cx| view.go(Place::Chat(chat), window, cx)))
                    .into_any_element(),
            );
        }
        if is_there {
            items.push(div().h(px(1.0)).my(px(4.0)).bg(colors(cx).line).into_any_element());
            items.push(
                ui::menu_item("about-folder", "Открыть папку", cx)
                    .child(ui::text("Открыть папку"))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.menu = None;
                        cx.open_with_system(&folder);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if items.is_empty() {
            return (row, width);
        }
        let menu = (self.menu == Some(Menu::About)).then(|| {
            let list = ui::menu(cx)
                .id("about-menu")
                .absolute()
                .top(px(32.0))
                .right_0()
                .min_w(px(200.0))
                .children(items)
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                    cx.stop_propagation();
                    view.menu = None;
                    cx.notify();
                }));
            deferred(list).with_priority(1)
        });
        let button =
            ui::icon_button("about-more", "dots", "Действия", cx).on_click(cx.listener(|view, _, _, cx| {
                view.menu = if view.menu == Some(Menu::About) { None } else { Some(Menu::About) };
                cx.notify();
            }));
        (row.child(div().relative().child(button).children(menu)), width + 36.0)
    }

    /// Документ о клиенте. Уход из поля сохраняет правку.
    pub fn about_doc(&self, in_chat: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(client) = &self.client else { return div().into_any_element() };
        let store = hub(cx).store.clone();
        let id = client.id;
        let (tools, room) = self.about_tools(in_chat, cx);
        let column = div()
            .w_full()
            .max_w(px(728.0))
            .pl(px(24.0))
            .pr(px(24.0 + room))
            .text_size(px(15.0))
            .line_height(px(25.0));
        // Кнопки не уезжают вместе с документом.
        let framed =
            |body: AnyElement| {
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(body)
                    .child(div().absolute().top(px(56.0)).left_0().right_0().flex().justify_center().child(
                        div().w_full().max_w(px(728.0)).px(px(24.0)).flex().justify_end().child(tools),
                    ))
                    .into_any_element()
            };
        if !client.folder.is_dir() {
            let place = client.folder.display();
            let missing = div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px(px(24.0))
                .child(ui::text(format!("Папки клиента нет на месте: {place}")))
                .into_any_element();
            return framed(missing);
        }
        let content = match &self.about_edit {
            // Поле прокручивается само и держит курсор на виду: чужая прокрутка за ним не следит.
            Some(edit) => column.flex_1().min_h_0().child(
                Textarea::new(&edit.input)
                    .aria_label("О клиенте")
                    .appearance(false)
                    .h_full()
                    .mx(px(-10.0))
                    .text_size(px(15.0))
                    .line_height(px(25.0)),
            ),
            None => {
                let text = store.about(id);
                let part = |name: &'static str, text: String| {
                    let store = store.clone();
                    ui::markdown((name, id as u64), text)
                        .image_source(move |uri| match store.file(id, uri) {
                            Ok(path) => ui::file(path),
                            Err(_) => ImageSource::from(std::path::PathBuf::new()),
                        })
                        .style(style())
                };
                let fresh = self.trace.wrote.as_ref().filter(|(_, at)| trace::is_fresh(*at));
                let split = fresh.and_then(|(name, at)| Some((name, *at, about::around(&text, name)?)));
                match split {
                    Some((name, at, (before, body, after))) => {
                        // Те же отступы ставит сама разметка: после раздела и сразу после имени клиента.
                        let gap = px(28.8);
                        let is_top = before.trim().lines().count() < 2;
                        let fresh = trace::written(name, at, part("about-fresh", body), cx);
                        column
                            .child(part("about-before", before))
                            .child(fresh.mt(if is_top { px(15.4) } else { gap }))
                            .child(div().mt(gap).child(part("about-after", after)))
                    }
                    None => column.child(part("about", text)),
                }
            }
        };
        let page = div()
            .id("about")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(52.0))
            .pb(px(60.0))
            .child(content)
            .into_any_element();
        framed(page)
    }

    fn edit_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client_id) = self.client.as_ref().map(|client| client.id) else { return };
        let base = hub(cx).store.about(client_id);
        let input = cx.new(|cx| TextareaState::new(window, cx).default_value(base.clone()));
        input.update(cx, |input, cx| input.focus(window, cx));
        let listen = cx.subscribe(&input, |view, _, event, cx| match event {
            InputEvent::Blur => view.save_about(cx),
            InputEvent::Change => hub(cx).agents.watch().typed(),
            _ => {}
        });
        let hold = hub(cx).agents.hold(Field::About);
        self.about_edit = Some(AboutEdit { client_id, base, input, _listen: listen, _hold: hold });
        cx.notify();
    }

    pub fn save_about(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.about_edit.take() else { return };
        cx.notify();
        let text = edit.input.read(cx).value().to_string();
        if text == edit.base {
            return;
        }
        let store = hub(cx).store.clone();
        let mut notice = None;
        let saved = store.edit_about(edit.client_id, |now| {
            if now == edit.base || now == text {
                return Ok(text.clone());
            }
            if let Some(merged) = about::merge(&edit.base, &text, now) {
                return Ok(merged);
            }
            let name = format!("about-другая-правка-{}.md", chrono::Local::now().format("%Y-%m-%d-%H%M%S"));
            std::fs::write(store.client_dir(edit.client_id).join(&name), now)?;
            notice = Some(format!("Документ правили в двух местах. Ваш текст сохранён, другой — в {name}"));
            Ok(text.clone())
        });
        if notice.is_some() {
            self.notice = notice;
        }
        if let Err(error) = saved {
            self.notice = Some(format!("Документ не сохранился: {error}"));
            self.about_edit = Some(edit);
        }
    }

    fn study_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client_id) = self.client.as_ref().map(|client| client.id) else { return };
        self.save_about(cx);
        let hub = hub(cx).clone();
        let text = if self.about_chat().is_some() {
            "Изучи клиента заново: что изменилось?"
        } else {
            "Изучи клиента по его папке"
        };
        let message =
            Message::User { text: text.into(), marks: Vec::new(), version: None, files: Vec::new() };
        let started = hub.store.about_chat(client_id).and_then(|chat| {
            hub.agents.send_auto(chat, message, &hub.settings)?;
            Ok(chat)
        });
        match started {
            Ok(chat) => self.go(Place::Chat(chat), window, cx),
            Err(error) => self.notice = Some(error.to_string()),
        }
    }
}

fn style() -> gpui_component::text::TextViewStyle {
    gpui_component::text::TextViewStyle::default().paragraph_gap(rems(0.6)).heading_font_size(|level, _| {
        match level {
            1 => px(31.0),
            2 => px(18.0),
            _ => px(15.0),
        }
    })
}

impl Workspace {
    /// «Кого ведём?»: первый запуск и каждый новый клиент.
    pub fn start_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let folder = self.new_folder(cx);
        let home = std::env::home_dir().unwrap_or_default();
        let shown = folder.strip_prefix(&home).unwrap_or(&folder).display().to_string();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(600.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .mb(px(24.0))
                            // Место выделения считается от левого края, поэтому `text_center` его сдвинул бы.
                            .flex()
                            .justify_center()
                            .text_size(px(28.0))
                            .line_height(px(36.0))
                            .font_weight(FontWeight::BOLD)
                            .child(ui::text("Кого ведём?")),
                    )
                    .child(self.composer(true, cx))
                    .child(
                        div()
                            .mt(px(12.0))
                            .pl(px(14.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_none().text_color(c.dim).child(ui::text("Файлы клиента")))
                            .child(div().flex_1().min_w_0().truncate().child(ui::text(shown)))
                            .child(ui::quiet("choose-folder", "Выбрать папку", cx).on_click(
                                cx.listener(|view, _, window, cx| view.ask_new_folder(window, cx)),
                            )),
                    ),
            )
            .text_color(c.ink)
            .into_any_element()
    }
}
