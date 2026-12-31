use std::time::Instant;

use gpui::{
    AnyElement, Context, Div, FontWeight, SharedString, Stateful, Window, canvas, div, prelude::*, px,
    relative,
};
use gpui_component::input::Textarea;
use gpui_component::text::TextView;
use lasysmm_core::agent::Live;
use lasysmm_core::model::{Fix, Idea, Line, Mark, Message, Part, Reference, Topic};

use crate::app::{Edge, Place, Workspace};
use crate::hub::hub;
use crate::settings::Page;
use crate::theme::colors;
use crate::timeline::pieces;
use crate::ui;

const WIDE: f32 = 852.0;

impl Workspace {
    pub fn hint(&self) -> &'static str {
        if self.is_recording() && self.is_dictating() {
            return "Слушаю…";
        }
        match self.chat() {
            None if self.is_starting() => "Аккаунт, сайт или пара слов",
            None => "Тема, идея или просто фото",
            Some(chat) if !chat.draft.marks.is_empty() => "Добавить словами",
            Some(chat) => match chat.messages.last() {
                Some(Message::Release) => "Например: подпись короче",
                Some(Message::References { .. }) => "Например: второй, но в помещении",
                Some(Message::Ideas { .. }) => "Например: первый, но с текстом из третьего",
                _ => "Сообщение",
            },
        }
    }

    pub fn new_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(client) = &self.client else { return div().into_any_element() };
        let title = format!("Что делаем для клиента «{}»?", client.name);
        let topics: Vec<_> =
            client.topics.iter().enumerate().map(|(i, topic)| self.topic(i, topic, cx)).collect();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(px(40.0))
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
                            .child(div().min_w_0().child(ui::text(title))),
                    )
                    .child(self.composer(true, cx))
                    .child(div().mt(px(18.0)).children(topics)),
            )
            .into_any_element()
    }

    fn topic(&self, i: usize, topic: &Topic, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let (taken, dropped) = (topic.title.clone(), topic.title.clone());
        let row = div()
            .id(("topic", i))
            .h(px(47.0))
            .px(px(14.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(20.0))
            .border_b_1()
            .border_color(c.line)
            .cursor_pointer()
            .group_hover("topic", |style| style.bg(c.stage))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(ui::text(topic.title.clone())))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(c.dim)
                    .child(ui::text(topic.reason.clone())),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                view.take_topic(taken.clone(), window, cx);
            }));
        let cross = ui::icon_button(("drop-topic", i), "close", "Больше не предлагать", cx)
            .on_click(cx.listener(move |view, _, _, cx| view.drop_topic(&dropped, true, cx)));
        // Крестик стоит за краем строки: группа шире неё, иначе он пропадёт по дороге к нему.
        div()
            .group("topic")
            .relative()
            .mr(px(-32.0))
            .pr(px(32.0))
            .child(row)
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .invisible()
                    .group_hover("topic", |style| style.visible())
                    .child(cross),
            )
            .into_any_element()
    }

    pub fn wide_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .child(self.messages(true, cx))
            .child(
                div()
                    .w_full()
                    .max_w(px(WIDE + 48.0))
                    .px(px(24.0))
                    .pb(px(20.0))
                    .child(self.composer(false, cx)),
            )
            .into_any_element()
    }

    pub fn narrow_chat(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .relative()
            .w(px(self.chat_width(window, cx)))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .child(self.messages(false, cx))
            .child(div().px(px(16.0)).pb(px(16.0)).child(self.composer(false, cx)))
            .child(Edge::Chat.handle())
            .into_any_element()
    }

    fn messages(&self, is_wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.chat();
        let mut items: Vec<AnyElement> = Vec::new();
        let all = chat.map(|chat| chat.messages.as_slice()).unwrap_or_default();
        let asked = chat.and_then(|chat| Some((chat.id, chat.asked.clone()?)));
        let question = asked.as_ref().and_then(|(_, asked)| {
            all.iter()
                .rposition(|message| matches!(message, Message::Agent { text } if *text == asked.question))
        });
        self.painted.replace(asked.filter(|_| question.is_some()).map(|(id, asked)| (id, asked, None)));
        for (i, message) in all.iter().enumerate() {
            // Подпись и комментарий правят за один раз: в чате это одна строка.
            if let [Message::Edited { .. }, Message::Edited { .. }, ..] = &all[i..] {
                continue;
            }
            let mut item = self.message(i, message, is_wide, cx);
            if question == Some(i) {
                item = item.map(|item| self.watched(item));
            }
            items.extend(item.map(|item| self.fresh_line(("message", i), i >= self.seen.0, item)));
        }
        if let Some(live) = self.live(cx) {
            items.push(self.live_lines(&live, cx));
        }
        div()
            .id("messages")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w_full()
                    .when(is_wide, |list| list.max_w(px(WIDE + 48.0)))
                    .min_h_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .gap(px(16.0))
                    .px(px(24.0))
                    .py(px(20.0))
                    .children(items),
            )
            .into_any_element()
    }

    /// Отмечает, с какого времени вопрос о заказе виден целиком: только тогда «да» относится к нему.
    fn watched(&self, question: AnyElement) -> AnyElement {
        let painted = self.painted.clone();
        let watch = canvas(
            move |row, window, _| {
                let view = window.content_mask().bounds;
                let is_seen =
                    window.is_window_active() && view.top() <= row.top() && row.bottom() <= view.bottom();
                if let Some((_, _, since)) = &mut *painted.borrow_mut() {
                    *since = is_seen.then(|| since.unwrap_or_else(Instant::now));
                }
            },
            |_, _, _, _| {},
        );
        div().relative().child(question).child(watch.absolute().inset_0().size_full()).into_any_element()
    }

    fn is_both_edited(&self, last: usize) -> bool {
        let messages = self.chat().map(|chat| &chat.messages[..=last]).unwrap_or_default();
        let parts = messages.iter().rev().map_while(|message| match message {
            Message::Edited { part, .. } => Some(*part),
            _ => None,
        });
        let mut parts = parts.peekable();
        let own = parts.peek().copied();
        parts.any(|part| Some(part) != own)
    }

    fn fresh_line(&self, id: (&'static str, usize), is_new: bool, line: AnyElement) -> AnyElement {
        if !is_new {
            return div().id(id).child(line).into_any_element();
        }
        ui::appear(id, 180, (0.0, 6.0), div().child(line)).into_any_element()
    }

    fn message(
        &self,
        i: usize,
        message: &Message,
        is_wide: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let c = colors(cx);
        Some(match message {
            Message::User { text, marks, files, .. } => {
                let bubble = div()
                    .map(
                        |bubble| if is_wide { bubble.max_w(px(560.0)) } else { bubble.max_w(relative(0.89)) },
                    )
                    .px(px(13.0))
                    .py(px(9.0))
                    .rounded(px(13.0))
                    .rounded_br(px(4.0))
                    .bg(c.bubble)
                    .cursor_text()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(marks.iter().enumerate().map(|(n, mark)| {
                        div()
                            .id(("said-mark", n))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(ui::pin(n + 1))
                            .child(div().min_w_0().child(ui::text(mark.text.clone())))
                    }))
                    .when(!text.is_empty(), |bubble| bubble.child(ui::text(text.clone())));
                let has_words = !text.is_empty() || !marks.is_empty();
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(8.0))
                    .when(has_words, |side| side.child(bubble))
                    .when(!files.is_empty(), |side| side.child(self.thumbs(files, 64.0, cx)))
                    .into_any_element()
            }
            Message::Edited { part, .. } => div()
                .flex()
                .justify_end()
                .text_color(c.dim)
                .child(ui::text(match part {
                    _ if self.is_both_edited(i) => "Подпись и первый комментарий поправлены",
                    Part::Caption => "Подпись поправлена",
                    Part::Comment => "Первый комментарий поправлен",
                }))
                .into_any_element(),
            Message::Agent { text } => self.words(i.to_string(), text).into_any_element(),
            Message::Steps { lines } => {
                let is_open = self.open_steps.contains(&i);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .text_color(c.dim)
                    .child(
                        div()
                            .id(("steps", i))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .cursor_pointer()
                            .hover(|style| style.text_color(c.ink))
                            .child(ui::text("Что сделал"))
                            .child(ui::icon(
                                if is_open { "chevron-down" } else { "chevron-right" },
                                16.0,
                                c.dim,
                            ))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if !view.open_steps.remove(&i) {
                                    view.open_steps.insert(i);
                                }
                                cx.notify();
                            })),
                    )
                    .when(is_open, |steps| {
                        steps.children(
                            self.steps(&i.to_string(), lines, usize::MAX, cx).into_iter().map(|(_, row)| row),
                        )
                    })
                    .into_any_element()
            }
            Message::Ideas { ideas, chosen } => self.ideas(i, ideas, *chosen, is_wide, cx).into_any_element(),
            Message::References { items, chosen } => {
                self.references(i, items, *chosen, is_wide, cx).into_any_element()
            }
            Message::Version { n, note, by_hand: true } => self.hand_line(*n, note, cx).into_any_element(),
            Message::Version { .. } => return None,
            Message::Proposal { section, text, accepted } => {
                self.proposal(i, section, text, *accepted, cx).into_any_element()
            }
            Message::Rewritten { section, is_returned, .. } => {
                let nth = self.chat().map_or(0, |chat| {
                    let before = chat.messages.iter().take(i);
                    before.filter(|message| matches!(message, Message::Rewritten { .. })).count()
                });
                let (text, label) = if *is_returned {
                    (format!("В разделе «{section}» прежний текст"), "Взять новый")
                } else {
                    (format!("Раздел «{section}» обновлён"), "Вернуть")
                };
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(div().min_w_0().text_color(c.dim).child(ui::text(text)))
                    .child(
                        ui::quiet(("swap", nth), label, cx)
                            .flex_none()
                            .on_click(cx.listener(move |view, _, _, cx| view.swap_section(nth, cx))),
                    )
                    .into_any_element()
            }
            Message::Release => self.release_card(cx),
            Message::Offer { text, fix } => div()
                .p(px(14.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(c.border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(div().min_w_0().cursor_text().child(ui::text(text.clone())))
                .child(match fix {
                    Fix::Login => ui::outlined(("offer", i), "Войти", cx)
                        .on_click(cx.listener(|view, _, _, cx| view.login(false, None, cx))),
                    _ => {
                        let page = page_of(*fix);
                        ui::outlined(("offer", i), "Открыть настройки", cx)
                            .on_click(move |_, _, cx| crate::settings::open(page, cx))
                    }
                })
                .into_any_element(),
            Message::Failure { text, fix } => {
                let label = match fix {
                    Fix::Retry => "Повторить",
                    Fix::Settings | Fix::Connections | Fix::Publishing => "Открыть настройки",
                    Fix::Resume => "Продолжить",
                    Fix::Login => "Войти",
                };
                let fix = *fix;
                div()
                    .p(px(14.0))
                    .rounded(px(12.0))
                    .bg(c.bad_soft)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(div().min_w_0().text_color(c.bad).cursor_text().child(ui::text(text.clone())))
                    .child(ui::outlined(("fix", i), label, cx).on_click(cx.listener(
                        move |view, _, _, cx| match fix {
                            Fix::Settings | Fix::Connections | Fix::Publishing => {
                                crate::settings::open(page_of(fix), cx)
                            }
                            Fix::Login => view.login(false, None, cx),
                            Fix::Retry | Fix::Resume => view.retry(cx),
                        },
                    )))
                    .when(page_of(fix).is_some(), |card| card.flex_wrap())
                    .into_any_element()
            }
        })
    }

    /// Правка руками: что поправлено и как вернуть прежнее.
    fn hand_line(&self, n: u32, note: &str, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let current = self.chat().and_then(|chat| chat.version);
        let before = self.versions.iter().find(|version| version.n == n).and_then(|version| version.parent);
        let mut letters = note.chars();
        let note: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
        div().flex().items_center().justify_between().text_color(c.dim).child(ui::text(note)).children(
            before.filter(|_| current == Some(n)).map(|before| {
                ui::quiet(("back", n as usize), "Вернуть", cx)
                    .text_color(c.ink)
                    .on_click(cx.listener(move |view, _, _, cx| view.set_version(before, cx)))
            }),
        )
    }

    fn proposal(
        &self,
        i: usize,
        section: &str,
        text: &str,
        accepted: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = colors(cx);
        let answer = match accepted {
            None => div()
                .flex()
                .gap(px(8.0))
                .child(
                    ui::outlined(("accept", i), "Принять", cx)
                        .on_click(cx.listener(move |view, _, _, cx| view.answer(i, true, cx))),
                )
                .child(
                    ui::quiet(("refuse", i), "Оставить как было", cx)
                        .h(px(34.0))
                        .on_click(cx.listener(move |view, _, _, cx| view.answer(i, false, cx))),
                ),
            Some(true) => div().text_color(c.dim).child(ui::text("Записано в документ")),
            Some(false) => div().text_color(c.dim).child(ui::text("Осталось как было")),
        };
        div()
            .p(px(14.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(c.border)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(ui::text(format!("Раздел «{section}»"))))
            .child(ui::markdown(
                SharedString::from(format!("proposal-{:?}-{i}", self.place)),
                text.to_owned(),
            ))
            .child(answer)
    }

    fn words(&self, i: String, text: &str) -> TextView {
        let id = match self.place {
            Place::Chat(id) => id,
            _ => 0,
        };
        ui::markdown(SharedString::from(format!("words-{id}-{i}")), text.to_owned())
    }

    fn ideas(
        &self,
        i: usize,
        ideas: &[Idea],
        chosen: Option<usize>,
        is_wide: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = colors(cx);
        let Place::Chat(chat_id) = self.place else { return div() };
        let dir = hub(cx).store.chat_dir(chat_id);
        let (width, gap) = if is_wide { (270.0, 20.0) } else { (112.0, 14.0) };
        let strip = if is_wide { 64.0 } else { 34.0 };
        div().w_full().flex().gap(px(gap)).children(ideas.iter().enumerate().map(|(n, idea)| {
            let is_chosen = chosen == Some(n);
            let length = idea.scene.is_video().then(|| clock(idea.scene.duration_ms()));
            let pieces = length.is_some().then(|| {
                let pictures = pieces(&dir.join(&idea.dir), &idea.scene);
                div().mt(px(8.0)).h(px(strip)).flex().gap(px(3.0)).children(pictures.into_iter().map(
                    |path| {
                        // Предел ширины на самом снимке через пропорции сжал бы и его высоту.
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(strip * 1.4))
                            .h_full()
                            .child(ui::photo(path).size_full().rounded(px(3.0)))
                    },
                ))
            });
            let kind = match &length {
                Some(length) => format!("{} · {length}", idea.scene.format.title()),
                None => idea.scene.format.title().into(),
            };
            div()
                .id(("idea", i * 10 + n))
                .flex_1()
                .min_w_0()
                .max_w(px(width))
                .flex()
                .flex_col()
                .cursor_pointer()
                .child(
                    div()
                        .relative()
                        .w_full()
                        .aspect_ratio(0.8)
                        .child(
                            ui::photo(ui::cover(&dir.join(&idea.dir)).unwrap_or_default())
                                .size_full()
                                .rounded(px(7.0)),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset(px(-4.0))
                                .rounded(px(10.0))
                                .border_2()
                                .border_color(if is_chosen { c.ink } else { gpui::transparent_black() })
                                .hover(|style| style.border_color(if is_chosen { c.ink } else { c.border })),
                        ),
                )
                .children(pieces)
                .children(length.filter(|_| !is_wide).map(|length| {
                    div().mt(px(4.0)).text_size(px(12.0)).text_color(c.dim).child(ui::text(length))
                }))
                .when(is_wide, |card| {
                    card.child(
                        div()
                            .mt(px(10.0))
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::text(idea.title.clone())),
                    )
                    .child(div().text_color(c.dim).child(ui::text(kind)))
                })
                .on_click(cx.listener(move |view, _, window, cx| {
                    if !is_chosen {
                        view.choose(i, n, window, cx);
                    }
                }))
        }))
    }

    fn references(
        &self,
        i: usize,
        items: &[Reference],
        chosen: Option<usize>,
        is_wide: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = colors(cx);
        let Place::Chat(chat_id) = self.place else { return div() };
        let dir = hub(cx).store.references_dir(chat_id);
        let (width, height, gap) = if is_wide { (271.0, 196.0, 19.0) } else { (112.0, 84.0, 14.0) };
        div().flex().flex_wrap().gap(px(gap)).children(items.iter().enumerate().map(|(n, item)| {
            let is_chosen = chosen == Some(n);
            div()
                .id(("reference", i * 10 + n))
                .w(px(width))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .cursor_pointer()
                .child(
                    ui::photo(dir.join(&item.file))
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(7.0))
                        .border_2()
                        .border_color(if is_chosen { c.ink } else { gpui::transparent_black() })
                        .hover(|style| style.opacity(0.92)),
                )
                .child(div().text_size(px(13.0)).text_color(c.dim).child(ui::text(item.trick.clone())))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.take_reference(i, n, window, cx);
                }))
        }))
    }

    /// Действия подряд сворачиваются в одну строку, слова агента их разделяют. Номер — первой строки.
    fn steps(
        &self,
        id: &str,
        lines: &[Line],
        new_from: usize,
        cx: &mut Context<Self>,
    ) -> Vec<(usize, AnyElement)> {
        let mut start = 0;
        lines
            .chunk_by(|a, b| matches!((a, b), (Line::Did { .. }, Line::Did { .. })))
            .map(|group| {
                let first = start;
                start += group.len();
                let row = match group {
                    [Line::Said(text)] => self.words(format!("{id}-{first}"), text).into_any_element(),
                    [Line::Did { did, failed }] => {
                        action(did.clone(), *failed, cx).id(("did", first)).into_any_element()
                    }
                    _ => self.group(format!("{id}-{first}"), group, first, new_from, cx),
                };
                (first, row)
            })
            .collect()
    }

    fn group(
        &self,
        id: String,
        lines: &[Line],
        first: usize,
        new_from: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = colors(cx);
        let actions = lines.iter().filter_map(|line| match line {
            Line::Did { did, failed } => Some((did.as_str(), *failed)),
            Line::Said(_) => None,
        });
        let actions: Vec<(&str, bool)> = actions.collect();
        let is_open = self.open_groups.contains(&id);
        let is_failed = actions.iter().any(|(_, failed)| *failed);
        let chevron = if is_open { "chevron-down" } else { "chevron-right" };
        let key = id.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                action(summary(&actions), is_failed, cx)
                    .id(SharedString::from(id))
                    .cursor_pointer()
                    .hover(|style| style.text_color(c.ink))
                    .child(ui::icon(chevron, 16.0, c.dim))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !view.open_groups.remove(&key) {
                            view.open_groups.insert(key.clone());
                        }
                        cx.notify();
                    })),
            )
            .when(is_open, |group| {
                group.children(actions.iter().enumerate().map(|(n, (did, failed))| {
                    let row = action((*did).to_owned(), *failed, cx).pl(px(25.0));
                    self.fresh_line(("action", first + n), first + n >= new_from, row.into_any_element())
                }))
            })
            .into_any_element()
    }

    fn live_lines(&self, live: &Live, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let seconds = live.since.elapsed().as_secs();
        let now = if seconds < 20 { live.now.clone() } else { format!("{} · {seconds} с", live.now) };
        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .children(
                self.steps(&format!("live-{}", live.run), &live.lines, self.seen.1, cx).into_iter().map(
                    |(i, row)| {
                        let row = div().text_color(c.dim).child(row);
                        self.fresh_line(("line", i), i >= self.seen.1, row.into_any_element())
                    },
                ),
            )
            .child(
                div()
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(ui::spinner(16.0, cx))
                    .child(ui::text(now).named("live-now")),
            )
            .into_any_element()
    }

    fn thumbs(&self, files: &[String], size: f32, cx: &Context<Self>) -> Div {
        let client_id = self.client.as_ref().map_or(0, |client| client.id);
        let store = &hub(cx).store;
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.0))
            .children(files.iter().filter_map(|name| ui::tile(client_id, name, size, store, cx)))
    }

    pub fn composer(&self, is_new: bool, cx: &mut Context<Self>) -> AnyElement {
        self.composer_shown.set(true);
        let c = colors(cx);
        let draft = self.draft();
        let has_marks = !draft.marks.is_empty();
        let rows =
            draft.marks.iter().enumerate().map(|(i, mark)| self.mark_row(i, mark, cx)).collect::<Vec<_>>();
        let files = (!draft.files.is_empty()).then(|| {
            let client_id = match &self.client {
                Some(client) if self.place != Place::NewClient => client.id,
                _ => self.adopted.unwrap_or(0),
            };
            let store = hub(cx).store.clone();
            let thumbs = draft.files.iter().enumerate().filter_map(|(i, name)| {
                let tile = ui::tile(client_id, name, 56.0, &store, cx)?;
                Some(
                    div().relative().child(tile).child(
                        ui::round_button(("drop-file", i), "close", "Убрать файл", cx)
                            .absolute()
                            .top(px(-6.0))
                            .right(px(-6.0))
                            .size(px(20.0))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.edit_draft(cx, |draft| {
                                    if i < draft.files.len() {
                                        draft.files.remove(i);
                                    }
                                });
                            })),
                    ),
                )
            });
            div().flex().flex_wrap().gap(px(8.0)).px(px(12.0)).pt(px(12.0)).children(thumbs)
        });
        let is_empty =
            !has_marks && draft.files.is_empty() && self.composer.read(cx).value().trim().is_empty();
        let send = cx.listener(|view, _, window, cx| view.send(window, cx));
        let button = if has_marks {
            ui::primary("send-marks", "Исправить всё", cx).on_click(send)
        } else if is_empty && self.live(cx).is_some() {
            ui::stop_button("stop", "Стоп", cx).on_click(cx.listener(|view, _, _, cx| view.stop(cx)))
        } else {
            ui::round_button("send", "arrow-up", "Отправить", cx).on_click(send)
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(
                self.notice.clone().map(|notice| div().px(px(8.0)).text_color(c.bad).child(ui::text(notice))),
            )
            .children(self.voice_unsaved(cx))
            .children(self.voice_trouble(cx))
            .child(
                div()
                    .relative()
                    .children(self.model_menu(is_new, cx))
                    .rounded(px(16.0))
                    .border_1()
                    .border_color(c.border)
                    .bg(c.paper)
                    .when(has_marks, |card| {
                        card.child(
                            div()
                                .id("marks")
                                .mx(px(6.0))
                                .py(px(8.0))
                                .max_h(px(300.0))
                                .overflow_y_scroll()
                                .border_b_1()
                                .border_color(c.line)
                                .children(rows),
                        )
                    })
                    .children(files)
                    .child(
                        div().px(px(4.0)).pt(px(5.0)).child(
                            Textarea::new(&self.composer)
                                .aria_label("Сообщение")
                                .appearance(false)
                                .text_size(px(14.0))
                                .line_height(px(20.0)),
                        ),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .pb(px(8.0))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                ui::icon_button("add-files", "plus", "Добавить файлы", cx)
                                    .size(px(32.0))
                                    .on_click(cx.listener(|view, _, window, cx| view.ask_files(window, cx))),
                            )
                            .child(self.model_button(cx))
                            .child(div().flex_1())
                            .child(self.voice_buttons(cx))
                            .child(button),
                    ),
            )
            .into_any_element()
    }

    fn mark_row(&self, i: usize, mark: &Mark, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = colors(cx);
        div()
            .id(("mark-row", i))
            .h(px(38.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(ui::pin(i + 1))
            .child(
                div()
                    .id(("mark-text", i))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .cursor_text()
                    .child(ui::text(mark.text.clone()))
                    .on_click(cx.listener(move |view, _, window, cx| view.reopen(i, window, cx))),
            )
            .child(div().text_size(px(13.0)).text_color(c.dim).child(ui::text(place_of(mark))))
            .child(
                ui::icon_button(("mark-remove", i), "close", "Удалить метку", cx)
                    .on_click(cx.listener(move |view, _, _, cx| view.remove_mark(i, cx))),
            )
    }
}

pub fn clock(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)
}

fn place_of(mark: &Mark) -> String {
    match (mark.at_ms, mark.to_ms) {
        (Some(from), Some(to)) => format!("{}–{}", clock(from), clock(to)),
        _ if mark.layer.as_deref() == Some("subtitles") => "субтитры".into(),
        (Some(at), None) => clock(at),
        _ => mark.slide.map_or(String::new(), |slide| format!("кадр {}", slide + 1)),
    }
}

fn action(text: String, failed: bool, cx: &gpui::App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(9.0))
        .child(ui::icon(if failed { "close" } else { "check" }, 16.0, colors(cx).dim))
        .child(div().min_w_0().child(ui::text(text)))
}

/// Перечень группы: одинаковые действия со счётчиком, из многих видов названы два.
fn summary(actions: &[(&str, bool)]) -> String {
    let mut kinds: Vec<(&str, usize)> = Vec::new();
    for &(did, _) in actions {
        match kinds.iter_mut().find(|(kind, _)| *kind == did) {
            Some((_, count)) => *count += 1,
            None => kinds.push((did, 1)),
        }
    }
    let shown = if kinds.len() > 3 { 2 } else { kinds.len() };
    let rest: usize = kinds[shown..].iter().map(|(_, count)| count).sum();
    let mut parts: Vec<String> = kinds[..shown]
        .iter()
        .enumerate()
        .map(|(i, &(did, count))| {
            let mut letters = did.chars();
            let first = letters.next().into_iter();
            let mut part: String =
                if i == 0 { did.into() } else { first.flat_map(char::to_lowercase).chain(letters).collect() };
            if count > 1 {
                part += &format!(" ×{count}");
            }
            part
        })
        .collect();
    if rest > 0 {
        parts.push(format!("ещё действий: {rest}"));
    }
    parts.join(", ")
}

/// Раздел настроек, где это чинится.
pub fn page_of(fix: Fix) -> Option<Page> {
    match fix {
        Fix::Settings => Some(Page::Models),
        Fix::Connections => Some(Page::Connections),
        Fix::Publishing => Some(Page::Publishing),
        Fix::Retry | Fix::Resume | Fix::Login => None,
    }
}
