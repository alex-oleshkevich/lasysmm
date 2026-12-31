use std::time::Duration;

use chrono::{Datelike, Days, Local, NaiveDate, Timelike};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, Entity, FontWeight, Subscription, Window, div,
    prelude::*, px,
};
use gpui_base::ElementExt as _;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use lasysmm_core::model::{Chat, ChatKind, Client, Status};
use lasysmm_core::planner::{Reply, Undo};
use lasysmm_core::release::local;
use lasysmm_core::{RUNTIME, dates};

use crate::app::{Edge, Place, Tab, Workspace};
use crate::hub::hub;
use crate::theme::{self, colors};
use crate::ui;

pub struct Schedule {
    pub weeks: i64,
    pub only: Option<i64>,
    pub input: Entity<TextareaState>,
    pub reply: Option<Reply>,
    /// Посты, которые переставили при открытом расписании, и их новое время: они обведены рамкой.
    pub moved: Vec<(i64, i64)>,
    is_thinking: bool,
    /// Праздник, для которого ещё не выбрали клиента.
    asking: Option<NaiveDate>,
    _listen: Subscription,
}

impl Schedule {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .submit_on_enter(true)
                .placeholder("Например: перенеси «Минус 20» на среду")
        });
        let listen = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                view.ask_planner(window, cx);
            }
        });
        Self {
            weeks: 0,
            only: None,
            input,
            reply: None,
            moved: Vec::new(),
            is_thinking: false,
            asking: None,
            _listen: listen,
        }
    }
}

#[derive(Clone)]
struct Dragged {
    id: i64,
    title: String,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        div()
            .px(px(12.0))
            .py(px(7.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(c.border)
            .bg(c.paper)
            .text_color(c.ink)
            .text_size(px(12.0))
            .child(self.title.clone())
    }
}

impl Workspace {
    fn planned(&self) -> impl Iterator<Item = &Chat> {
        self.chats.iter().filter(|chat| chat.kit.is_some() && chat.kind == ChatKind::Post)
    }

    pub fn has_trouble(&self) -> bool {
        self.planned().any(|chat| chat.trouble.is_some())
    }

    fn ask_planner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let words = self.schedule.input.read(cx).value().trim().to_owned();
        if words.is_empty() || self.schedule.is_thinking {
            return;
        }
        self.schedule.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.schedule.is_thinking = true;
        self.notice = None;
        self.schedule.reply = None;
        let hub = hub(cx).clone();
        let only = self.schedule.only;
        let asked = RUNTIME.spawn(async move { hub.planner.ask(&hub.settings, only, &words).await });
        cx.spawn(async move |view, cx| {
            let answer = asked.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Прервалось")));
            let _ = view.update(cx, |view: &mut Self, cx| {
                view.schedule.is_thinking = false;
                view.schedule.reply = Some(match answer {
                    Ok(reply) => reply,
                    Err(error) => Reply { text: error.to_string(), undo: Vec::new() },
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn undo(&mut self, undo: Vec<Undo>, cx: &mut Context<Self>) {
        self.schedule.reply = Some(Reply { text: "Вернул как было.".into(), undo: Vec::new() });
        self.on_server(cx, move |hub, _| async move { hub.planner.undo(&hub.settings, undo).await });
    }

    fn drop_on(&mut self, dragged: &Dragged, date: NaiveDate, cx: &mut Context<Self>) {
        let Some(kit) = self.chats.iter().find(|c| c.id == dragged.id).and_then(|c| c.kit.clone()) else {
            return;
        };
        let old = local(kit.at);
        let time = format!("{:02}:{:02}", old.hour(), old.minute());
        let Some(at) = dates::moment(&date.to_string(), &time).filter(|_| old.date_naive() != date) else {
            return;
        };
        if at < Local::now().timestamp() {
            self.schedule.reply =
                Some(Reply { text: "Это время уже прошло.".into(), undo: Vec::new() });
            cx.notify();
            return;
        }
        let id = dragged.id;
        self.schedule.reply = Some(Reply {
            text: format!(
                "«{}» теперь в {}, {}, в {time}.",
                dragged.title,
                accusative(date),
                dates::day_month(date)
            ),
            undo: vec![Undo::Move { chat_id: id, at: kit.at }],
        });
        self.on_server(cx, move |hub, server| async move { hub.releases.reschedule(&server, id, at).await });
    }

    fn pick_topic(&mut self, client: i64, date: NaiveDate, window: &mut Window, cx: &mut Context<Self>) {
        self.schedule.asking = None;
        if !self.open_client(client, window, cx) {
            return;
        }
        // Просьба встала бы на место набранного, а расшифровка дописалась бы уже к ней.
        if self.is_dictating() {
            self.notice = Some("Голос ещё не стал текстом. Подберите тему, когда он появится в поле".into());
            return cx.notify();
        }
        let name = dates::holiday(date).unwrap_or("праздник");
        let asked = format!("Пост к {}, {name}. Предложи темы", dates::day_month(date));
        let typed = self.composer.read(cx).value().trim().to_string();
        let text = if typed.is_empty() { asked } else { format!("{typed} {asked}") };
        self.composer.update(cx, |input, cx| input.set_value(text, window, cx));
        self.keep_text(cx);
        cx.notify();
    }

    pub fn schedule_page(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let today = Local::now().date_naive();
        let monday = today - Days::new(u64::from(today.weekday().num_days_from_monday()));
        let first = monday + chrono::Duration::days(self.schedule.weeks * 14);
        let last = first + Days::new(13);
        let trouble = self.planned().find(|chat| chat.trouble.is_some()).cloned();
        let trouble = trouble.and_then(|chat| self.trouble_bar(&chat, cx));

        let step = |id: &'static str, icon: &str, label: &'static str, by: i64, cx: &mut Context<Self>| {
            ui::icon_button(id, icon, label, cx)
                .size(px(32.0))
                .border_1()
                .border_color(c.border)
                .bg(c.paper)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.schedule.weeks += by;
                    view.schedule.moved.clear();
                    cx.notify();
                }))
        };
        let head = div()
            .h(px(60.0))
            .px(px(20.0))
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_size(px(22.0)).font_weight(FontWeight::BOLD).child(ui::text(format!(
                "{} – {}",
                dates::day_month(first),
                dates::day_month(last)
            ))))
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(step("before", "chevron-left", "Раньше", -1, cx))
                    .child(step("after", "chevron-right", "Позже", 1, cx)),
            );
        let names = div().h(px(26.0)).flex().border_b_1().border_color(c.line).children(
            dates::SHORT_DAYS.map(|name| {
                div().flex_1().pl(px(12.0)).text_size(px(13.0)).text_color(c.dim).child(ui::text(name))
            }),
        );
        let weeks = (0..2).map(|week| {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .when(week == 0, |row| row.border_b_1().border_color(c.line))
                .children((0..7).map(|day| self.day(first + Days::new(week * 7 + day), today, cx)))
                .into_any_element()
        });
        let weeks: Vec<AnyElement> = weeks.collect();

        let plan = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(head)
            .children(trouble.map(|bar| div().px(px(20.0)).pb(px(12.0)).child(bar)))
            .child(names)
            .children(weeks)
            .child(self.planner_line(cx));
        let side = self.schedule_side(window, cx);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(self.steady("plan-side", c.side, side))
            .child(self.arriving("plan", self.shift, c.paper, plan))
            .into_any_element()
    }

    fn schedule_side(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let store = hub(cx).store.clone();
        let now = Local::now();
        let waiting = |client: Option<i64>| {
            self.planned()
                .filter(move |chat| client.is_none_or(|id| id == chat.client_id))
                .filter(|chat| chat.status == Status::Scheduled)
                .filter_map(|chat| chat.kit.as_ref().map(|kit| kit.at))
                .collect::<Vec<_>>()
        };
        let row = |id: usize, is_on: bool| {
            div()
                .id(("side", id))
                .h(px(52.0))
                .flex_none()
                .px(px(10.0))
                .flex()
                .items_center()
                .gap(px(11.0))
                .rounded(px(9.0))
                .cursor_pointer()
                .map(|row| if is_on { row.bg(c.picked) } else { row.hover(|style| style.bg(c.hover)) })
        };
        let words = |name: String, below: String, is_bad: bool| {
            div()
                .min_w_0()
                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(ui::text(name)))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .line_height(px(15.0))
                        .text_color(if is_bad { c.bad } else { c.dim })
                        .child(ui::text(below)),
                )
        };
        let count = waiting(None).len();
        let all = row(0, self.schedule.only.is_none())
            .child(faces(&self.clients, &store))
            .child(words("Все клиенты".into(), format!("{count} {} в плане", posts_word(count)), false))
            .on_click(cx.listener(|view, _, _, cx| {
                view.schedule.only = None;
                view.schedule.moved.clear();
                cx.notify();
            }));
        let rows: Vec<AnyElement> =
            self.clients
                .iter()
                .map(|client| {
                    let id = client.id;
                    let bad = self.planned().find(|chat| chat.client_id == id && chat.trouble.is_some());
                    let is_bad = bad.is_some_and(|chat| !chat.trouble.as_ref().is_some_and(|t| t.is_due));
                    let below = if let Some(chat) = bad {
                        match &chat.trouble {
                            _ if chat.status == Status::Published => "нет комментария",
                            Some(trouble) if trouble.is_due => "пора выложить",
                            Some(trouble) if trouble.is_silent => "сервер молчит",
                            Some(trouble) if trouble.is_unknown => "вышел ли пост, неизвестно",
                            Some(trouble) if trouble.is_lost => "пост не в расписании",
                            _ => "не вышел пост",
                        }
                        .into()
                    } else {
                        waiting(Some(id)).into_iter().min().map_or("пока пусто".into(), |at| {
                            dates::near(local(at), now.date_naive())
                        })
                    };
                    row(id as usize, self.schedule.only == Some(id))
                        .child(ui::avatar(client, &store, 32.0))
                        .child(words(client.name.clone(), below, is_bad))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.schedule.only = Some(id);
                            view.schedule.moved.clear();
                            if view.client.as_ref().is_none_or(|client| client.id != id)
                                && view.open_client(id, window, cx)
                            {
                                view.show_tab(Tab::Schedule, window, cx);
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
        div()
            .relative()
            .w(px(self.side_width(window, cx)))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c.side)
            .child(
                div()
                    .id("side-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(10.0))
                    .pt(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(all)
                    .children(rows),
            )
            .child(
                div().p(px(10.0)).child(
                    div()
                        .id("side-new-client")
                        .h(px(36.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .rounded(px(7.0))
                        .text_size(px(13.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(c.hover))
                        .child(ui::icon("plus", 18.0, c.ink))
                        .child(ui::text("Новый клиент"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.go(Place::NewClient, window, cx);
                        })),
                ),
            )
            .child(Edge::Side.handle())
    }

    fn day(&self, date: NaiveDate, today: NaiveDate, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let mut chats: Vec<(i64, Chat)> = self
            .planned()
            .filter(|chat| self.schedule.only.is_none_or(|id| id == chat.client_id))
            .filter_map(|chat| Some((chat.kit.as_ref()?.at, chat.clone())))
            .filter(|(at, _)| local(*at).date_naive() == date)
            .collect();
        chats.sort_by_key(|(at, chat)| (*at, chat.id));
        let holiday = dates::holiday(date);
        let is_empty = chats.is_empty();
        let cards: Vec<AnyElement> =
            chats.iter().map(|(at, chat)| self.schedule_card(*at, chat, cx)).collect();
        let number = div()
            .text_size(px(13.0))
            .font_weight(FontWeight::SEMIBOLD)
            .when(date == today, |day| day.px(px(7.0)).rounded(px(6.0)).bg(c.picked))
            .when(date < today, |day| day.text_color(c.dim))
            .child(ui::text(date.day().to_string()));
        let ask = (is_empty && holiday.is_some() && date >= today).then(|| {
            if self.schedule.asking == Some(date) {
                let choices = self.clients.iter().map(|client| {
                    let id = client.id;
                    ui::quiet(("for-client", id as u64), client.name.clone(), cx).justify_start().on_click(
                        cx.listener(move |view, _, window, cx| {
                            view.pick_topic(id, date, window, cx);
                        }),
                    )
                });
                return div()
                    .flex()
                    .flex_col()
                    .child(
                        div().px(px(10.0)).text_size(px(12.0)).text_color(c.dim).child(ui::text("Для кого?")),
                    )
                    .children(choices)
                    .into_any_element();
            }
            ui::quiet("pick-topic", "Подобрать тему", cx)
                .h_auto()
                .min_h(px(28.0))
                .flex_shrink(1.0)
                .max_w_full()
                .px(px(4.0))
                .self_start()
                .text_size(px(13.0))
                .text_color(c.dim)
                .on_click(cx.listener(move |view, _, window, cx| {
                    let only = view.schedule.only.or(match view.clients.as_slice() {
                        [client] => Some(client.id),
                        _ => None,
                    });
                    match only {
                        Some(client) => view.pick_topic(client, date, window, cx),
                        None => {
                            view.schedule.asking = Some(date);
                            cx.notify();
                        }
                    }
                }))
                .into_any_element()
        });
        let id = date.num_days_from_ce() as usize;
        div()
            .id(("day", id))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when(date.weekday().num_days_from_monday() < 6, |day| day.border_r_1().border_color(c.line))
            .drag_over::<Dragged>(move |style, _, _, _| style.bg(c.stage))
            .on_drop(cx.listener(move |view, dragged: &Dragged, _, cx| view.drop_on(dragged, date, cx)))
            .child(
                div()
                    .h(px(37.0))
                    .flex_none()
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(number)
                    .children(holiday.map(|name| {
                        div().min_w_0().truncate().text_size(px(13.0)).text_color(c.dim).child(ui::text(name))
                    })),
            )
            .child(
                div()
                    .id(("cards", id))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.0))
                    .pb(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(cards)
                    .children(ask),
            )
            .contain_text_selection(("day-text", id))
            .into_any_element()
    }

    fn schedule_card(&self, at: i64, chat: &Chat, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let id = chat.id;
        let moved = self.schedule.moved.contains(&(id, at)).then_some(("moved", at as u64));
        let at = local(at);
        let client = self.clients.iter().find(|client| client.id == chat.client_id);
        let version = chat.kit.as_ref().map_or(1, |kit| kit.version);
        let dir = hub(cx).store.version_dir(id, version);
        let cover = ui::cover(&dir);
        let is_bad = chat.trouble.as_ref().is_some_and(|trouble| !trouble.is_due);
        let can_move = matches!(chat.status, Status::Scheduled | Status::Failed);
        let mark = if is_bad {
            Some(ui::icon("warning", 16.0, c.bad))
        } else {
            (chat.status == Status::Published).then(|| ui::icon("check", 16.0, c.ok))
        };
        div()
            .id(("card", id as u64))
            .flex_none()
            .rounded(px(8.0))
            .border_1()
            .border_color(if is_bad { c.bad } else { c.line })
            .bg(c.paper)
            .overflow_hidden()
            .cursor_pointer()
            .hover(|style| style.border_color(if is_bad { c.bad } else { c.border }))
            .child(
                div()
                    .id("cover")
                    .h(px(58.0))
                    .w_full()
                    .bg(c.stage)
                    .children(cover.map(|path| ui::photo(path).size_full().rounded_t(px(7.0))))
                    // Не вся карточка: протяжка по её тексту выделяет текст.
                    .when(can_move, |cover| {
                        cover.on_drag(Dragged { id, title: chat.title.clone() }, |dragged, _, _, cx| {
                            let dragged = dragged.clone();
                            cx.new(|_| dragged)
                        })
                    }),
            )
            .child(
                div()
                    .px(px(9.0))
                    .py(px(6.0))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(5.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                div().when(is_bad, |time| time.text_color(c.bad)).child(ui::text(format!(
                                    "{:02}:{:02}",
                                    at.hour(),
                                    at.minute()
                                ))),
                            )
                            .children(client.map(|client| {
                                div()
                                    .flex_1()
                                    .min_w(px(48.0))
                                    .truncate()
                                    .text_color(theme::client(client.color, cx))
                                    .child(ui::text(client.name.clone()))
                            }))
                            .children(mark),
                    )
                    .child(div().truncate().child(ui::text(chat.title.clone()))),
            )
            .when_some(moved, |card, moved| {
                let ring = div().absolute().inset_0().rounded(px(7.0)).border_2().border_color(c.ink);
                card.relative().child(ring.with_animation(
                    moved,
                    Animation::new(Duration::from_secs(1)),
                    |ring, done| ring.opacity(((1.0 - done) / 0.4).min(1.0)),
                ))
            })
            .on_click(cx.listener(move |view, _, window, cx| view.go(Place::Chat(id), window, cx)))
            .into_any_element()
    }

    fn planner_line(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let answer = if self.schedule.is_thinking {
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(ui::spinner(16.0, cx))
                    .child(ui::text("Смотрю расписание")),
            )
        } else if let Some(notice) = &self.notice {
            Some(div().text_color(c.bad).child(ui::text(notice.clone())))
        } else {
            self.schedule.reply.clone().map(|reply| {
                let text = ui::markdown("planner-reply", reply.text);
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex_1().min_w_0().child(text))
                    .children(Some(reply.undo).filter(|undo| !undo.is_empty()).map(|undo| {
                        ui::quiet("undo", "Вернуть", cx)
                            .on_click(cx.listener(move |view, _, _, cx| view.undo(undo.clone(), cx)))
                    }))
            })
        };
        div()
            .flex_none()
            .px(px(20.0))
            .pt(px(12.0))
            .pb(px(16.0))
            .border_t_1()
            .border_color(c.line)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .children(answer)
            .child(
                div()
                    .min_h(px(48.0))
                    .pl(px(16.0))
                    .pr(px(8.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(c.border)
                    .child(
                        div().flex_1().min_w_0().child(
                            Textarea::new(&self.schedule.input)
                                .aria_label("Расписание словами")
                                .appearance(false)
                                .ml(px(-6.0))
                                .text_size(px(14.0))
                                .line_height(px(20.0)),
                        ),
                    )
                    .child(
                        ui::round_button("ask-planner", "arrow-up", "Отправить", cx)
                            .on_click(cx.listener(|view, _, window, cx| view.ask_planner(window, cx))),
                    ),
            )
    }

    pub fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        // С расписания поля указаний не видно: незаписанное осталось бы там без объяснения.
        if tab == Tab::Schedule && !self.keep_instructions(cx) {
            return;
        }
        self.tab = tab;
        self.notice = None;
        if self.page() != self.page {
            self.save_field(cx);
            self.turn(0.0, cx);
        }
        self.menu = None;
        let input = if tab == Tab::Work { &self.composer } else { &self.schedule.input };
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }
}

fn accusative(date: NaiveDate) -> &'static str {
    match dates::weekday(date) {
        "среда" => "среду",
        "пятница" => "пятницу",
        "суббота" => "субботу",
        other => other,
    }
}

fn posts_word(count: usize) -> &'static str {
    match (count % 10, count % 100) {
        (_, 11..=14) => "постов",
        (1, _) => "пост",
        (2..=4, _) => "поста",
        _ => "постов",
    }
}

fn faces(clients: &[Client], store: &lasysmm_core::store::Store) -> Div {
    if let [client] = clients {
        return ui::avatar(client, store, 32.0);
    }
    div()
        .size(px(32.0))
        .flex_none()
        .flex()
        .flex_wrap()
        .content_center()
        .justify_center()
        .gap(px(1.0))
        .children(clients.iter().take(4).map(|client| ui::avatar(client, store, 15.0)))
}
