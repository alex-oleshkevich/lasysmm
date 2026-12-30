use gpui::{AnyElement, Context, Div, FontWeight, Stateful, Window, deferred, div, prelude::*, px};
use lasysmm_core::model::{Chat, ChatKind, Message, Status};

use crate::app::{Doomed, Edge, Menu, Place, Workspace};
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

impl Workspace {
    pub fn sidebar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let side = div()
            .relative()
            .w(px(self.side_width(window, cx)))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c.side);
        let Some(client) = self.client.as_ref() else { return side.into_any_element() };

        let store = hub(cx).store.clone();
        let picker = div()
            .id("client")
            .h(px(46.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(c.border)
            .bg(c.paper)
            .cursor_pointer()
            .child(ui::avatar(client, &store, 28.0))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(ui::text(client.name.clone())),
            )
            .child(ui::icon("chevron-down", 16.0, c.ink))
            .on_click(cx.listener(|view, _, _, cx| {
                view.menu = if view.menu == Some(Menu::Clients) { None } else { Some(Menu::Clients) };
                cx.notify();
            }));
        let menu = (self.menu == Some(Menu::Clients)).then(|| {
            let items = self.clients.iter().map(|other| {
                let id = other.id;
                if self.deleting == Some(Doomed::Client(id)) {
                    let question = if store.is_own_folder(other) {
                        format!("Удалить «{}» и все посты?", other.name)
                    } else {
                        format!("Убрать «{}»? Папка останется", other.name)
                    };
                    return self.ask_delete(Doomed::Client(id), question, cx).into_any_element();
                }
                ui::menu_item(("client", id as u64), other.name.clone(), cx)
                    .group("line")
                    .child(ui::avatar(other, &store, 24.0))
                    .child(div().flex_1().truncate().child(ui::text(other.name.clone())))
                    .child(
                        // Галочка и корзина делят одно место: в узкой панели на имя иначе не остаётся ширины.
                        div()
                            .relative()
                            .size(px(22.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(id == client.id, |slot| {
                                slot.child(
                                    ui::icon("check", 16.0, c.ink)
                                        .group_hover("line", |style| style.invisible()),
                                )
                            })
                            .child(self.trash(Doomed::Client(id), cx).absolute().top_0().left_0()),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_client(id, window, cx);
                    }))
                    .into_any_element()
            });
            let list = ui::menu(cx)
                .id("clients-menu")
                .absolute()
                .top(px(50.0))
                .left_0()
                .right_0()
                .max_h(px(480.0))
                .overflow_y_scroll()
                .children(items)
                .child(div().h(px(1.0)).my(px(4.0)).bg(c.line))
                .child(
                    ui::menu_item("new-client", "Новый клиент", cx)
                        .child(div().w(px(24.0)).flex().justify_center().child(ui::icon("plus", 18.0, c.ink)))
                        .child(ui::text("Новый клиент"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.go(Place::NewClient, window, cx);
                        })),
                )
                .child(
                    ui::menu_item("open-folder", "Открыть папку", cx)
                        .child(div().w(px(24.0)).flex().justify_center().child(ui::icon("file", 18.0, c.ink)))
                        .child(ui::text("Открыть папку"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.menu = None;
                            view.ask_folder(window, cx);
                        })),
                )
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                    cx.stop_propagation();
                    view.menu = None;
                    cx.notify();
                }));
            deferred(list).with_priority(1)
        });

        let mut lists: Vec<AnyElement> = Vec::new();
        for (status, title) in [
            (Status::Draft, "В работе"),
            (Status::Failed, "Не вышли"),
            (Status::Scheduled, "В расписании"),
            (Status::Published, "Вышли"),
        ] {
            let chats: Vec<_> = self
                .chats
                .iter()
                .filter(|chat| {
                    chat.client_id == client.id && chat.kind == ChatKind::Post && chat.status == status
                })
                .collect();
            if chats.is_empty() {
                continue;
            }
            lists.push(
                div()
                    .px(px(10.0))
                    .pt(px(12.0))
                    .pb(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.dim)
                    .child(ui::text(title))
                    .into_any_element(),
            );
            for chat in chats {
                let id = chat.id;
                let is_on = self.place == Place::Chat(id);
                if self.deleting == Some(Doomed::Chat(id)) {
                    lists.push(self.ask_delete(Doomed::Chat(id), "Удалить?".into(), cx).into_any_element());
                    continue;
                }
                lists.push(
                    row(("chat", id as u64), is_on, cx)
                        .group("line")
                        .child(div().flex_1().truncate().child(ui::text(chat.name().to_owned())))
                        .when(chat.busy && !is_on, |row| row.child(ui::spinner(14.0, cx)))
                        .when(status != Status::Scheduled, |row| row.child(self.trash(Doomed::Chat(id), cx)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.go(Place::Chat(id), window, cx);
                        }))
                        .into_any_element(),
                );
            }
        }

        side.child(
            div()
                .relative()
                .flex_none()
                .px(px(12.0))
                .pt(px(14.0))
                .child(div().relative().child(picker).children(menu)),
        )
        .child(
            div()
                .id("chats")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(12.0))
                .pt(px(14.0))
                .pb(px(14.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    row("new-chat", self.place == Place::New, cx)
                        .child(ui::icon("plus", 18.0, c.ink))
                        .child(ui::text("Новый чат"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.go(Place::New, window, cx);
                        })),
                )
                .children(lists),
        )
        .child(
            div()
                .flex_none()
                .px(px(12.0))
                .py(px(10.0))
                .border_t_1()
                .border_color(c.line)
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    row("about", self.place == Place::About, cx)
                        .child(ui::icon("file", 18.0, c.ink))
                        .child(ui::text("О клиенте"))
                        .on_click(cx.listener(|view, _, window, cx| view.open_about(window, cx))),
                )
                .child(
                    row("library", self.place == Place::Library, cx)
                        .child(ui::icon("grid", 18.0, c.ink))
                        .child(ui::text("Библиотека"))
                        .on_click(cx.listener(|view, _, window, cx| view.open_library(window, cx))),
                )
                .child(
                    row("client-settings", self.place == Place::ClientSettings, cx)
                        .child(ui::icon("settings", 18.0, c.ink))
                        .child(ui::text("Настройки клиента"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.go(Place::ClientSettings, window, cx);
                        })),
                ),
        )
        .child(Edge::Side.handle())
        .into_any_element()
    }
}

impl Workspace {
    fn trash(&self, doomed: Doomed, cx: &Context<Self>) -> Stateful<Div> {
        let id = match doomed {
            Doomed::Chat(id) => ("trash-chat", id as u64),
            Doomed::Client(id) => ("trash-client", id as u64),
        };
        ui::icon_button(id, "trash", "Удалить", cx)
            .size(px(22.0))
            .invisible()
            .group_hover("line", |style| style.visible())
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                view.deleting = Some(doomed);
                cx.notify();
            }))
    }

    fn ask_delete(&self, doomed: Doomed, question: String, cx: &Context<Self>) -> Div {
        let c = colors(cx);
        div()
            .min_h(px(34.0))
            .flex_none()
            .pl(px(10.0))
            .py(px(2.0))
            .flex()
            .items_center()
            .rounded(px(7.0))
            .bg(c.bad_soft)
            .text_size(px(13.0))
            .child(div().flex_1().min_w_0().child(ui::text(question)))
            .child(
                ui::quiet("delete-yes", "Да", cx)
                    .text_color(c.bad)
                    .on_click(cx.listener(move |view, _, window, cx| view.delete(doomed, window, cx))),
            )
            .child(ui::quiet("delete-no", "Нет", cx).on_click(cx.listener(|view, _, _, cx| {
                view.deleting = None;
                cx.notify();
            })))
    }

    pub fn about_chat(&self) -> Option<&Chat> {
        let client = self.client.as_ref()?.id;
        self.chats.iter().find(|chat| chat.client_id == client && chat.kind == ChatKind::About)
    }

    /// Пока разведка идёт или ждёт ответа, документ открывается вместе с её чатом.
    fn open_about(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let waits = |chat: &&Chat| {
            chat.busy
                || chat.messages.iter().any(|m| matches!(m, Message::Proposal { accepted: None, .. }))
                || match chat.messages.last() {
                    Some(Message::Agent { text }) => text.trim_end().ends_with('?'),
                    Some(Message::Failure { .. }) => true,
                    _ => false,
                }
        };
        let place = self.about_chat().filter(waits).map_or(Place::About, |chat| Place::Chat(chat.id));
        self.go(place, window, cx);
    }
}

fn row(id: impl Into<gpui::ElementId>, is_on: bool, cx: &Context<Workspace>) -> Stateful<Div> {
    let c = colors(cx);
    div()
        .id(id)
        .h(px(34.0))
        .flex_none()
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(7.0))
        .rounded(px(7.0))
        .text_size(px(13.0))
        .cursor_pointer()
        .map(|row| match is_on {
            true => row.bg(c.picked).font_weight(FontWeight::SEMIBOLD),
            false => row.hover(|style| style.bg(c.hover)),
        })
}
