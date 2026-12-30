use gpui::{
    AnyElement, Context, Entity, FontWeight, ImageSource, Subscription, Window, div, prelude::*, px, rems,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use lasysmm_core::about;
use lasysmm_core::model::Message;

use crate::app::{Place, Workspace};
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

/// Открытая правка документа. `base` — что было в файле, когда её начали.
pub struct AboutEdit {
    client_id: i64,
    base: String,
    pub input: Entity<TextareaState>,
    _listen: Subscription,
}

impl Workspace {
    pub fn about_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let is_studied = self.about_chat().is_some();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .pt(px(18.0))
                    .px(px(24.0))
                    .flex()
                    .justify_end()
                    .children(self.about_button(cx))
                    .children(self.about_chat().map(|chat| {
                        let id = chat.id;
                        ui::quiet("about-chat", "Разговор", cx).on_click(
                            cx.listener(move |view, _, window, cx| view.go(Place::Chat(id), window, cx)),
                        )
                    }))
                    .children(self.client.as_ref().map(|client| {
                        let (id, folder, file) =
                            (client.id, client.folder.clone(), client.folder.join("about.md"));
                        if !folder.is_dir() {
                            return div().child(ui::quiet("folder", "Указать папку", cx).on_click(
                                cx.listener(move |view, _, window, cx| view.ask_moved(id, window, cx)),
                            ));
                        }
                        div()
                            .flex()
                            .child(
                                ui::quiet("about-file", "Открыть файл", cx)
                                    .on_click(move |_, _, cx| cx.open_with_system(&file)),
                            )
                            .child(
                                ui::quiet("folder", "Открыть папку", cx)
                                    .on_click(move |_, _, cx| cx.open_with_system(&folder)),
                            )
                            .child(
                                ui::quiet("again", if is_studied { "Изучить заново" } else { "Изучить" }, cx)
                                    .on_click(
                                        cx.listener(|view, _, window, cx| view.study_again(window, cx)),
                                    ),
                            )
                    })),
            )
            .child(self.about_doc(4.0, cx))
            .children(self.notice.clone().map(|notice| {
                div().flex_none().px(px(24.0)).py(px(12.0)).text_color(colors(cx).bad).child(notice)
            }))
            .into_any_element()
    }

    pub fn about_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.client.as_ref().filter(|client| client.folder.is_dir())?;
        // Нажатие на «Готово» уже сохраняет документ уходом из поля, поэтому номера у кнопок разные.
        Some(if self.about_edit.is_some() {
            ui::quiet("about-done", "Готово", cx)
                .on_click(cx.listener(|view, _, _, cx| view.save_about(cx)))
                .into_any_element()
        } else {
            ui::quiet("about-edit", "Править", cx)
                .on_click(cx.listener(|view, _, window, cx| view.edit_about(window, cx)))
                .into_any_element()
        })
    }

    /// Документ о клиенте. Уход из поля сохраняет правку.
    pub fn about_doc(&self, top: f32, cx: &mut Context<Self>) -> AnyElement {
        let Some(client) = &self.client else { return div().into_any_element() };
        let store = hub(cx).store.clone();
        let id = client.id;
        let column = div().w_full().max_w(px(728.0)).px(px(24.0)).text_size(px(15.0)).line_height(px(25.0));
        if !client.folder.is_dir() {
            let place = client.folder.display();
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px(px(24.0))
                .child(format!("Папки клиента нет на месте: {place}"))
                .into_any_element();
        }
        let content = match &self.about_edit {
            Some(edit) => column.child(
                Textarea::new(&edit.input)
                    .aria_label("О клиенте")
                    .appearance(false)
                    .mx(px(-10.0))
                    .text_size(px(15.0))
                    .line_height(px(25.0)),
            ),
            None => column.child(
                ui::markdown(("about", id as u64), store.about(id))
                    .image_source(move |uri| match store.file(id, uri) {
                        Ok(path) => ui::file(path),
                        Err(_) => ImageSource::from(std::path::PathBuf::new()),
                    })
                    .style(style()),
            ),
        };
        div()
            .id("about")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(top))
            .pb(px(60.0))
            .child(content)
            .into_any_element()
    }

    fn edit_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client_id) = self.client.as_ref().map(|client| client.id) else { return };
        let base = hub(cx).store.about(client_id);
        let input =
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(12, 2000).default_value(base.clone()));
        input.update(cx, |input, cx| input.focus(window, cx));
        let listen = cx.subscribe(&input, |view, _, event, cx| {
            if matches!(event, InputEvent::Blur) {
                view.save_about(cx);
            }
        });
        self.about_edit = Some(AboutEdit { client_id, base, input, _listen: listen });
        cx.notify();
    }

    pub fn save_about(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.about_edit.take() else { return };
        cx.notify();
        let mut text = edit.input.read(cx).value().to_string();
        if text == edit.base {
            return;
        }
        let store = hub(cx).store.clone();
        let now = store.about(edit.client_id);
        let saved = (|| -> anyhow::Result<()> {
            if now != edit.base && now != text {
                if let Some(merged) = about::merge(&edit.base, &text, &now) {
                    text = merged;
                } else {
                    let name =
                        format!("about-другая-правка-{}.md", chrono::Local::now().format("%Y-%m-%d-%H%M%S"));
                    std::fs::write(store.client_dir(edit.client_id).join(&name), &now)?;
                    self.notice = Some(format!(
                        "Документ правили в двух местах. Ваш текст сохранён, другой — в {name}"
                    ));
                }
            }
            store.save_about(edit.client_id, &text)
        })();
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
            hub.agents.send(chat, message, &hub.settings)?;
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
                            .text_center()
                            .text_size(px(28.0))
                            .line_height(px(36.0))
                            .font_weight(FontWeight::BOLD)
                            .child("Кого ведём?"),
                    )
                    .child(self.composer(56.0, cx))
                    .child(
                        div()
                            .mt(px(12.0))
                            .pl(px(14.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_none().text_color(c.dim).child("Файлы клиента"))
                            .child(div().flex_1().min_w_0().truncate().child(shown))
                            .child(ui::quiet("choose-folder", "Выбрать папку", cx).on_click(
                                cx.listener(|view, _, window, cx| view.ask_new_folder(window, cx)),
                            )),
                    ),
            )
            .text_color(c.ink)
            .into_any_element()
    }
}
