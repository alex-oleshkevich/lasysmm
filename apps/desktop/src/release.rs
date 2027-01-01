use std::time::{Duration, Instant};

use chrono::{Days, Local, Timelike};
use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, ScrollHandle, Subscription, Window, deferred, div,
    prelude::*, px,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::tooltip::Tooltip;
use lasysmm_core::RUNTIME;
use lasysmm_core::dates;
use lasysmm_core::model::{Account, Chat, CommentStatus, Kit, Message, Part, Status, Version};
use lasysmm_core::release::{CHECKING, NO_ACCOUNT, Server, is_manual, is_open, local, on_server};
use lasysmm_core::settings::cloud;

use crate::app::{Menu, Place, Workspace};
use crate::hub::hub;
use crate::settings::Page;
use crate::theme::colors;
use crate::ui;

/// Откуда скачивают: каждое место показывает только свой успех.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Download {
    All,
    Due,
    Slide(usize),
}

pub struct ReleaseForm {
    chat_id: i64,
    caption: Entity<TextareaState>,
    comment: Entity<TextareaState>,
    /// Подпись и комментарий, с которых поля начались. Поле, которое не меняли, правку агента не затирает.
    seen: [String; 2],
    wants_comment: bool,
    scroll: ScrollHandle,
    _listen: Vec<Subscription>,
}

pub struct Login {
    client: i64,
    /// Ответ отменённого входа приходит позже и уже ничего не меняет.
    id: u64,
    state: LoginState,
}

enum LoginState {
    Waiting,
    /// К одному входу привязано несколько аккаунтов.
    Pick(Vec<Account>),
    Failed(String),
}

fn server(cx: &App) -> anyhow::Result<Server> {
    Server::of(hub(cx).settings.server.as_deref())
}

fn notify(title: String, text: String) {
    RUNTIME.spawn_blocking(move || {
        // Рабочий стол на Linux читает текст как разметку, а слова в нём бывают чужие.
        let text = text.replace('<', "");
        let shown = notify_rust::Notification::new().appname("lasysmm").summary(&title).body(&text).show();
        if let Err(error) = shown {
            tracing::warn!(%error, "уведомление не показалось");
        }
    });
}

pub fn notify_updated(client: &str, sections: &str) {
    notify(format!("Документ о клиенте «{client}» обновлён"), sections.into());
}

fn remind(cx: &App) {
    if let Ok(due) = hub(cx).releases.due() {
        for chat in due {
            notify(
                format!("Пора выложить «{}»", chat.title),
                "Файл и подпись готовы, откройте пост в приложении".into(),
            );
        }
    }
}

/// Сверка с сервером публикации. Он выкладывает и без нас, здесь только узнаём итог.
pub fn sync(cx: &mut App) {
    remind(cx);
    let hub = hub(cx).clone();
    // Посты, которые уже на сервере, выйдут и после выключения публикации: за ними следим дальше.
    let is_needed =
        hub.settings.publishes || hub.store.chats().is_ok_and(|chats| chats.iter().any(on_server));
    if hub.settings.server.is_none() || !is_needed {
        return;
    }
    let Ok(server) = server(cx) else {
        // Ключ пропал: о просроченных постах говорим так же, как при молчащем сервере.
        let _ = hub.releases.lost_touch();
        return;
    };
    RUNTIME.spawn(async move {
        match hub.releases.sync(&server).await {
            Ok(broken) => {
                for chat in broken {
                    let title = match &chat.trouble {
                        _ if chat.status == Status::Published => {
                            format!("«{}» вышел без комментария", chat.title)
                        }
                        Some(trouble) if trouble.is_lost => format!("«{}» не в расписании", chat.title),
                        Some(trouble) if trouble.is_unknown => {
                            format!("Вышел ли «{}», неизвестно", chat.title)
                        }
                        _ => format!("«{}» не вышел", chat.title),
                    };
                    notify(title, chat.trouble.map(|trouble| trouble.text).unwrap_or_default());
                }
            }
            Err(error) => {
                tracing::debug!(%error, "сервер публикации недоступен");
                let _ = hub.releases.lost_touch();
            }
        }
    });
}

pub fn keep_syncing(cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut asked: Option<Instant> = None;
        loop {
            let is_soon = cx.update(|cx| {
                // Общий сервер один на всех: без дела спрашиваем его реже.
                let is_shared = hub(cx).settings.server.as_deref() == Some(cloud().as_str());
                let now = Local::now().timestamp();
                let chats = hub(cx).store.chats().unwrap_or_default();
                let is_soon = chats
                    .iter()
                    .any(|chat| chat.release_error.as_deref() == Some(CHECKING) || is_coming_out(chat, now));
                // Срок прошёл, а ответа нет: такой пост ждут, но уже не у экрана.
                let is_late = |chat: &Chat| {
                    chat.status == Status::Scheduled && chat.kit.as_ref().is_some_and(|kit| kit.at <= now)
                };
                // Неизвестно, дошла ли отправка, или комментарий ещё в пути.
                let is_unsure = |chat: &Chat| {
                    chat.sent.is_some()
                        || chat.status == Status::Published && chat.comment_status == CommentStatus::Waiting
                };
                let quiet = match () {
                    _ if chats.iter().any(|chat| is_unsure(chat) && is_open(chat)) => 30,
                    _ if chats.iter().any(|chat| is_late(chat) && is_open(chat)) => 300,
                    _ => 1800,
                };
                let is_time = asked.is_none_or(|at| at.elapsed() >= Duration::from_secs(quiet));
                if is_soon || !is_shared || is_time {
                    asked = Some(Instant::now());
                    sync(cx);
                } else {
                    remind(cx);
                }
                is_soon
            });
            // Пост выходит прямо сейчас: ответ сервера ждут на экране.
            let pause = if is_soon { 4 } else { 30 };
            cx.background_executor().timer(Duration::from_secs(pause)).await;
        }
    })
    .detach();
}

/// Срок пришёл, а итога ещё нет. Через полчаса частые вопросы уже не помогут.
fn is_coming_out(chat: &Chat, now: i64) -> bool {
    chat.status == Status::Scheduled
        && chat.trouble.is_none()
        && on_server(chat)
        && chat.kit.as_ref().is_some_and(|kit| kit.at <= now && kit.at > now - 1800)
}

/// Человек только что нажал и ждёт итога на экране.
fn follow(chat_id: i64, cx: &mut App) {
    cx.spawn(async move |cx| {
        for _ in 0..40 {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let is_going = cx.update(|cx| {
                let hub = hub(cx);
                let is_sending = hub.releases.is_sending(chat_id);
                let now = Local::now().timestamp();
                let is_going = hub.store.chat(chat_id).is_ok_and(|chat| {
                    let waits_comment = on_server(&chat) && chat.comment_status == CommentStatus::Waiting;
                    is_coming_out(&chat, now) || chat.status == Status::Published && waits_comment
                });
                if is_going && !is_sending {
                    sync(cx);
                }
                is_going || is_sending
            });
            if !is_going {
                return;
            }
        }
    })
    .detach();
}

impl Workspace {
    /// Поля для подписи и комментария одни на карточку и на пост. Они подхватывают правки агента.
    pub fn refresh_release(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_text = |chat: &&Chat| chat.version.is_some() || chat.messages.contains(&Message::Release);
        let Some(chat) = self.chat().filter(has_text).cloned() else {
            self.release = None;
            return;
        };
        if let Some(form) = self.release.as_mut().filter(|form| form.chat_id == chat.id) {
            let fields = [(&form.caption, chat.caption), (&form.comment, chat.comment)];
            for ((input, text), seen) in fields.into_iter().zip(&mut form.seen) {
                let value = input.read(cx).value();
                if value != text {
                    if value != *seen {
                        continue;
                    }
                    input.update(cx, |input, cx| input.set_value(text, window, cx));
                }
                *seen = input.read(cx).value().to_string();
            }
            return;
        }
        let input = |text: &str, hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let text = text.to_owned();
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 14).placeholder(hint).default_value(text))
        };
        let caption = input(&chat.caption, "Подпись", window, cx);
        let comment = input(&chat.comment, "Первый комментарий", window, cx);
        let listen = [&caption, &comment]
            .map(|input| {
                cx.subscribe(input, |view, _, event, cx| match event {
                    InputEvent::Blur => _ = view.keep_release(cx),
                    InputEvent::Change => hub(cx).agents.watch().typed(),
                    _ => {}
                })
            })
            .into();
        let seen = [&caption, &comment].map(|input| input.read(cx).value().to_string());
        self.release = Some(ReleaseForm {
            chat_id: chat.id,
            caption,
            comment,
            wants_comment: !chat.comment.is_empty(),
            seen,
            scroll: ScrollHandle::new(),
            _listen: listen,
        });
    }

    /// `false` — текст не записался и остаётся в поле. Уходить от него и выпускать пост нельзя.
    pub fn keep_release(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(form) = &mut self.release else { return true };
        let now = [&form.caption, &form.comment].map(|input| input.read(cx).value().to_string());
        if now == form.seen {
            return true;
        }
        let kept = hub(cx).store.edit_chat(form.chat_id, |chat| {
            for ((part, now), old) in [Part::Caption, Part::Comment].into_iter().zip(&now).zip(&form.seen) {
                if now != old {
                    chat.rewrite(part, now.clone());
                }
            }
        });
        match kept {
            Ok(()) => {
                form.seen = now;
                self.is_closing = false;
            }
            Err(error) => {
                self.notice = Some(format!("Текст поста не сохранился: {error}"));
                cx.notify();
                return false;
            }
        }
        true
    }

    pub fn open_caption(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        self.save_field(cx);
        if let Some(form) = &self.release {
            let (at, field) = match part {
                Part::Caption => (0, &form.caption),
                Part::Comment => (1, &form.comment),
            };
            // Под длинной подписью поле комментария иначе осталось бы за краем.
            form.scroll.scroll_to_top_of_item(at);
            field.update(cx, |input, cx| input.focus(window, cx));
            self.is_caption_open = true;
        }
        cx.notify();
    }

    pub fn close_caption(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = self.is_caption_open;
        if was_open {
            self.is_caption_open = !self.keep_release(cx);
            cx.notify();
        }
        was_open
    }

    /// Подпись целиком и первый комментарий поверх кадра, их правят прямо здесь.
    pub fn caption_form(&self, height: f32, cx: &mut Context<Self>) -> Option<Div> {
        let c = colors(cx);
        let form = self.release.as_ref().filter(|_| self.is_caption_open)?;
        let form = div()
            .id("caption-form")
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .max_h(px(height * 0.8))
            .p(px(14.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .rounded_b(px(10.0))
            .border_t_1()
            .border_color(c.line)
            .bg(c.paper)
            .text_color(c.ink)
            .child(
                div()
                    .id("caption-fields")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&form.scroll)
                    .px(px(14.0))
                    .mx(px(-14.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(text_field("Подпись и хештеги", &form.caption, false, cx).flex_none())
                    .child(text_field("Первый комментарий", &form.comment, false, cx).flex_none()),
            )
            .child(div().flex_none().flex().justify_end().child(
                ui::outlined("caption-done", "Готово", cx).on_click(cx.listener(|view, _, _, cx| {
                    view.notice = None;
                    view.close_caption(cx);
                })),
            ))
            .on_mouse_down_out(cx.listener(|view, _, _, cx| _ = view.close_caption(cx)));
        // Клик мимо только закрывает правку: без заслона он ещё и поставил бы метку на кадре.
        Some(div().absolute().inset_0().occlude().child(form))
    }

    pub fn open_release(&mut self, cx: &mut Context<Self>) {
        if !self.settle_hand(cx) {
            return;
        }
        let Place::Chat(id) = self.place else { return };
        let tomorrow = Local::now().date_naive().checked_add_days(Days::new(1)).unwrap_or_default();
        let at = dates::moment(&tomorrow.to_string(), "19:00");
        let _ = hub(cx).store.edit_chat(id, |chat| {
            chat.release_at = chat.release_at.or(at);
            chat.release_error = None;
            chat.drop_messages(|message| *message == Message::Release);
            chat.messages
                .push(Message::Agent { text: "Проверьте и подтвердите.".into() });
            chat.messages.push(Message::Release);
        });
    }

    pub fn approve(&mut self, cx: &mut Context<Self>) {
        if !self.settle_hand(cx) {
            return;
        }
        self.notice = None;
        if !self.keep_release(cx) {
            return;
        }
        if let Place::Chat(id) = self.place {
            hub(cx).releases.approve(server(cx), hub(cx).settings.publishes, id);
            follow(id, cx);
        }
        cx.notify();
    }

    fn publish_now(&mut self, cx: &mut Context<Self>) {
        if !self.settle_hand(cx) || !self.keep_release(cx) {
            return;
        }
        self.set_release_at(Local::now().timestamp(), cx);
        self.approve(cx);
    }

    fn set_release_at(&mut self, at: i64, cx: &mut Context<Self>) {
        self.menu = None;
        if let Place::Chat(id) = self.place {
            let _ = hub(cx).store.edit_chat(id, |chat| {
                chat.release_at = Some(at);
                chat.release_error = None;
            });
        }
        cx.notify();
    }

    pub fn login(&mut self, can_publish: bool, then_retry: Option<i64>, cx: &mut Context<Self>) {
        self.start_login(can_publish, then_retry, false, cx);
    }

    /// Вход в браузере. `then_retry` — чат, чей пост ждёт этого входа.
    fn start_login(
        &mut self,
        can_publish: bool,
        then_retry: Option<i64>,
        is_change: bool,
        cx: &mut Context<Self>,
    ) {
        let client = match then_retry.and_then(|id| self.chats.iter().find(|chat| chat.id == id)) {
            Some(chat) => Some(chat.client_id),
            None => self.client.as_ref().map(|client| client.id),
        };
        let Some(client) = client else { return };
        if then_retry.is_none() && !hub(cx).settings.publishes {
            crate::settings::open(Some(Page::Publishing), cx);
            return;
        }
        let server = match server(cx) {
            Ok(server) => server,
            Err(_) => {
                crate::settings::open(Some(Page::Publishing), cx);
                return;
            }
        };
        let known = self.clients.iter().find(|c| c.id == client);
        let handle = known.map(|c| c.handle.clone()).unwrap_or_default();
        // Новый вход заменяет ключ аккаунта на сервере: права публиковать не должны пропасть.
        let asks_publishing = can_publish || known.is_some_and(|c| c.account.is_some());
        self.logins += 1;
        let id = self.logins;
        self.login = Some(Login { client, id, state: LoginState::Waiting });
        cx.notify();
        let (link, opened) = futures::channel::oneshot::channel();
        let asked = RUNTIME.spawn(async move {
            // Аккаунт могли подключить раньше: тогда второй вход не нужен.
            if can_publish && !is_change && then_retry.is_none() && !handle.is_empty() {
                let known = server.accounts().await?;
                if let Some(found) = known.into_iter().find(|a| a.can_publish && a.username == handle) {
                    return Ok(vec![found]);
                }
            }
            let login = server.start_login(asks_publishing).await?;
            let _ = link.send(login.url.clone());
            server.wait_login(login).await
        });
        cx.spawn(async move |view, cx| {
            if let Ok(url) = opened.await {
                cx.update(|cx| cx.open_url(&url));
            }
            let answer = asked.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Вход прервался")));
            let _ = view.update(cx, |view: &mut Self, cx| {
                if view.login.as_ref().is_none_or(|login| login.id != id) {
                    return;
                }
                let failed = |state| Some(Login { client, id, state });
                match answer {
                    // Вход заново обновил ключи на сервере, аккаунт у клиента прежний.
                    Ok(_) if then_retry.is_some() => view.login = None,
                    Ok(accounts) if accounts.len() == 1 || !can_publish => {
                        let mut account = accounts[0].clone();
                        if accounts.len() > 1 {
                            account.username.clear();
                        }
                        view.connect(client, account, can_publish, cx);
                    }
                    Ok(accounts) => view.login = failed(LoginState::Pick(accounts)),
                    Err(error) => view.login = failed(LoginState::Failed(error.to_string())),
                }
                if let Some(chat) = then_retry.filter(|_| view.login.is_none()) {
                    view.retry_release(chat, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn connect(&mut self, client: i64, account: Account, can_publish: bool, cx: &mut Context<Self>) {
        self.login = None;
        let hub = hub(cx).clone();
        let _ = hub.store.edit_client(client, |client| {
            let is_own = client.account.as_ref().is_some_and(|old| old.username == client.handle);
            if client.handle.is_empty() || can_publish && is_own {
                client.handle = account.username.clone();
            }
            if can_publish {
                client.account = Some(account);
            }
        });
        // Карточка вырастет на строку, а кнопки в ней должны остаться на виду.
        if self.scroll.max_offset().y + self.scroll.offset().y < px(8.0) {
            self.scroll.scroll_to_bottom();
        }
        for chat in self.chats.iter().filter(|chat| chat.client_id == client && needs_account(chat)) {
            let _ = hub.store.edit_chat(chat.id, |chat| chat.release_error = None);
        }
        // Вошли ради разведки: пусть сразу дочитает посты.
        if !can_publish && let Ok(chat) = hub.store.about_chat(client) {
            let message = Message::User {
                text: "Вошёл в Инстаграм, посмотри посты".into(),
                marks: Vec::new(),
                version: None,
                files: Vec::new(),
            };
            let _ = hub.agents.send_auto(chat, message, &hub.settings);
        }
        cx.notify();
    }

    fn login_of(&self, client: i64) -> Option<&LoginState> {
        self.login.as_ref().filter(|login| login.client == client).map(|login| &login.state)
    }

    fn change_account(&mut self, client: i64, cx: &mut Context<Self>) {
        self.pick_client(client, cx);
        self.start_login(true, None, true, cx);
    }

    pub fn retry_release(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        self.repeat(chat_id, false, cx);
    }

    fn repeat(&mut self, chat_id: i64, again: bool, cx: &mut Context<Self>) {
        self.on_server(
            cx,
            move |hub, server| async move { hub.releases.retry(&server, chat_id, again).await },
        );
        follow(chat_id, cx);
    }

    /// Действие на сервере публикации; ошибка появляется над полем ввода.
    pub fn on_server<F>(
        &mut self,
        cx: &mut Context<Self>,
        act: impl FnOnce(crate::hub::Hub, anyhow::Result<Server>) -> F + Send + 'static,
    ) where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let hub = hub(cx).clone();
        let server = server(cx);
        self.notice = None;
        let asked = RUNTIME.spawn(async move { act(hub, server).await });
        cx.spawn(async move |view, cx| {
            let outcome = asked.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Прервалось")));
            let _ = view.update(cx, |view: &mut Self, cx| {
                if let Err(error) = outcome {
                    view.notice = Some(error.to_string());
                    view.schedule.reply = None;
                    // Прошлый ответ мог потеряться: сервер знает, чем всё кончилось.
                    sync(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn release_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let (Some(chat), Some(form), Some(client)) = (self.chat(), &self.release, &self.client) else {
            return div().into_any_element();
        };
        let format = self.versions.iter().find(|v| Some(v.n) == chat.version).map(|v| v.scene.format);
        let has_caption = format.is_none_or(|format| format.has_caption());
        let line = || div().border_b_1().border_color(c.line).px(px(14.0));
        let part = |label: &'static str, input: &Entity<TextareaState>| {
            line().py(px(9.0)).child(text_field(label, input, self.is_caption_open, cx))
        };
        let comment = if form.wants_comment || !chat.comment.is_empty() {
            part("Первый комментарий", &form.comment).into_any_element()
        } else {
            line()
                .id("add-comment")
                .py(px(11.0))
                .cursor_pointer()
                .hover(|style| style.bg(c.stage))
                .child(ui::text("Добавить комментарий"))
                .on_click(cx.listener(|view, _, window, cx| {
                    if let Some(form) = &mut view.release {
                        form.wants_comment = true;
                        form.comment.update(cx, |input, cx| input.focus(window, cx));
                    }
                    cx.notify();
                }))
                .into_any_element()
        };

        div()
            .rounded(px(12.0))
            .border_1()
            .border_color(c.border)
            .when(has_caption, |card| card.child(part("Подпись и хештеги", &form.caption)).child(comment))
            .child(self.when_line(chat, cx))
            .child(self.account_line(chat, client.account.as_ref(), cx))
            .children(
                chat.release_error
                    .clone()
                    .map(|error| div().px(px(14.0)).pb(px(12.0)).text_color(c.bad).child(ui::text(error))),
            )
            .children(self.trouble_bar(chat, cx).map(|bar| bar.flex_wrap().m(px(8.0))))
            .into_any_element()
    }

    fn when_line(&self, chat: &Chat, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let at = local(chat.release_at.unwrap_or_else(|| Local::now().timestamp()));
        let day = at.date_naive();
        let time = format!("{:02}:{:02}", at.hour(), at.minute());
        // Меню открывается на выбранном, время в нём начинается с семи утра.
        let day_index = (day - Local::now().date_naive()).num_days().max(0) as usize;
        let time_index = (at.hour() * 2 + at.minute() / 30).saturating_sub(14) as usize;
        let day_text = |day| {
            let short = dates::SHORT_DAYS[chrono::Datelike::weekday(&day).num_days_from_monday() as usize];
            format!("{short}, {}", dates::day_month(day))
        };
        let picker = |id: &'static str, text: String, menu: Menu, chosen: usize, cx: &mut Context<Self>| {
            div()
                .id(id)
                .h(px(44.0))
                .px(px(14.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .cursor_pointer()
                .hover(|style| style.bg(c.stage))
                .font_weight(FontWeight::MEDIUM)
                .child(ui::text(text))
                .child(ui::icon("chevron-down", 16.0, c.ink))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.menu = if view.menu == Some(menu) { None } else { Some(menu) };
                    view.when_scroll.scroll_to_item(chosen);
                    cx.notify();
                }))
        };
        let list = |items: Vec<(String, i64, bool)>, cx: &mut Context<Self>| {
            deferred(
                ui::menu(cx)
                    .id("when-menu")
                    .absolute()
                    .bottom(px(46.0))
                    .left(px(6.0))
                    .right(px(6.0))
                    .max_h(px(280.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.when_scroll)
                    .children(items.into_iter().enumerate().map(|(i, (text, at, is_on))| {
                        ui::menu_item(("when", i), text.clone(), cx)
                            .flex_none()
                            .when(is_on, |item| item.bg(c.stage).font_weight(FontWeight::SEMIBOLD))
                            .child(ui::text(text))
                            .on_click(cx.listener(move |view, _, _, cx| view.set_release_at(at, cx)))
                    }))
                    .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                        // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                        cx.stop_propagation();
                        view.menu = None;
                        cx.notify();
                    })),
            )
            .with_priority(1)
        };
        let days = (self.menu == Some(Menu::Day)).then(|| {
            let today = Local::now().date_naive();
            let items = (0..60)
                .filter_map(|i| today.checked_add_days(Days::new(i)))
                .filter_map(|date| {
                    let mut text = day_text(date);
                    if let Some(name) = dates::holiday(date) {
                        text += &format!(" · {name}");
                    }
                    Some((text, dates::moment(&date.to_string(), &time)?, date == day))
                })
                .collect();
            list(items, cx)
        });
        let times = (self.menu == Some(Menu::Time)).then(|| {
            let items = (14..48)
                .map(|half| format!("{:02}:{:02}", half / 2, half % 2 * 30))
                .filter_map(|text| {
                    let at = dates::moment(&day.to_string(), &text)?;
                    let is_on = text == time;
                    Some((text, at, is_on))
                })
                .collect();
            list(items, cx)
        });
        div()
            .flex()
            .border_b_1()
            .border_color(c.line)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .border_r_1()
                    .border_color(c.line)
                    .child(picker("day", day_text(day), Menu::Day, day_index, cx))
                    .children(days),
            )
            .child(
                div()
                    .relative()
                    .w(px(92.0))
                    .child(picker("time", time.clone(), Menu::Time, time_index, cx))
                    .children(times),
            )
    }

    fn account_line(&self, chat: &Chat, account: Option<&Account>, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let row = div()
            .min_h(px(54.0))
            .px(px(10.0))
            .pl(px(14.0))
            .py(px(8.0))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(10.0));
        if self.is_manual(chat, cx) {
            return self.manual_line(chat, row, cx);
        }
        let is_published = chat.status == Status::Published;
        let account =
            if is_published { chat.kit.as_ref().map(|kit| &kit.account).or(account) } else { account };
        let is_choosing = !is_published && self.login_of(chat.client_id).is_some();
        let old = account.filter(|_| is_choosing && !needs_account(chat));
        let keep = old.map(|old| {
            ui::quiet("keep-account", format!("Оставить @{}", old.username), cx).on_click(cx.listener(
                |view, _, _, cx| {
                    view.login = None;
                    cx.notify();
                },
            ))
        });
        let account = account.filter(|_| is_published || !needs_account(chat) && !is_choosing);
        if account.is_none() && !is_published {
            return match self.login_of(chat.client_id) {
                Some(LoginState::Waiting) => row
                    .child(
                        div()
                            .flex()
                            .gap(px(9.0))
                            .child(ui::spinner(16.0, cx))
                            .child(ui::text("Жду вход в браузере")),
                    )
                    .child(ui::quiet("cancel-login", "Отменить", cx).on_click(cx.listener(
                        |view, _, _, cx| {
                            view.login = None;
                            cx.notify();
                        },
                    ))),
                Some(LoginState::Pick(accounts)) => {
                    let client = chat.client_id;
                    row.flex_col()
                        .items_start()
                        .child(ui::text("Какой аккаунт?"))
                        .children(accounts.iter().cloned().enumerate().map(|(i, account)| {
                            ui::outlined(("account", i), format!("@{}", account.username), cx).on_click(
                                cx.listener(move |view, _, _, cx| {
                                    view.connect(client, account.clone(), true, cx);
                                }),
                            )
                        }))
                        .children(keep)
                }
                failed => {
                    let error = match failed {
                        Some(LoginState::Failed(error)) => error.clone(),
                        _ => String::new(),
                    };
                    let error = div().max_w_full().text_color(c.bad).child(ui::text(error));
                    row.child(error).children(keep).child(
                        ui::primary("login", "Войти в Инстаграм", cx)
                            .ml_auto()
                            .on_click(cx.listener(|view, _, _, cx| view.login(true, None, cx))),
                    )
                }
            };
        }
        let client = chat.client_id;
        let can_change = chat.kit.is_none() && chat.sent.is_none();
        let name = account.filter(|account| !is_published || !account.username.is_empty()).map(|account| {
            let username = format!("@{}", account.username);
            // Имя само и есть кнопка: слово «Сменить» закрывало бы его или сдвигало соседнюю кнопку.
            let name = if can_change && !is_published {
                ui::quiet("change-account", username, cx)
                    .px(px(6.0))
                    .ml(px(-6.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .tooltip(|window, cx| Tooltip::new("Сменить аккаунт").build(window, cx))
                    .on_click(cx.listener(move |view, _, _, cx| view.change_account(client, cx)))
                    .into_any_element()
            } else {
                div().child(ui::text(username)).into_any_element()
            };
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .children(self.client.as_ref().map(|client| ui::avatar(client, &hub(cx).store, 24.0)))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
        });
        let row = row.children(name);
        if hub(cx).releases.is_sending(chat.id) {
            let id = chat.id;
            if chat.release_error.as_deref() == Some(CHECKING) {
                return row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(ui::spinner(16.0, cx))
                        .child(ui::text("Отменяю…")),
                );
            }
            return row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(ui::spinner(16.0, cx))
                    .child(ui::text("Отправляю…"))
                    .child(ui::quiet("cancel-sending", "Отменить", cx).on_click(cx.listener(
                        move |_, _, _, cx| {
                            hub(cx).releases.cancel(server(cx), id);
                            sync(cx);
                            cx.notify();
                        },
                    ))),
            );
        }
        match chat.status {
            Status::Published if chat.link.is_empty() => {
                row.child(div().text_color(c.ok).child(ui::text("Вышел")))
            }
            Status::Published => {
                let link = chat.link.clone();
                row.child(
                    ui::quiet("open-post", "Открыть в Инстаграме", cx)
                        .on_click(move |_, _, cx| cx.open_url(&link)),
                )
            }
            Status::Scheduled
                if chat.trouble.is_none()
                    && chat
                        .kit
                        .as_ref()
                        .is_some_and(|kit| !kit.is_manual && is_same(chat, kit, &self.versions)) =>
            {
                let state = div().flex().items_center().gap(px(6.0)).pr(px(8.0));
                row.child(if is_coming_out(chat, Local::now().timestamp()) {
                    state.child(ui::spinner(16.0, cx)).child(ui::text("Публикую…"))
                } else {
                    state
                        .text_color(c.ok)
                        .child(ui::icon("check", 18.0, c.ok))
                        .child(ui::text("В расписании"))
                })
            }
            _ if chat.trouble.is_some()
                && chat.kit.as_ref().is_some_and(|kit| is_same(chat, kit, &self.versions)) =>
            {
                row
            }
            status => {
                let label = if chat.kit.as_ref().is_some_and(|kit| kit.is_manual) {
                    "Передать на сервер"
                } else if status == Status::Scheduled {
                    "Заменить в расписании"
                } else if chat.release_error.is_some() {
                    "Повторить"
                } else {
                    "Поставить в расписание"
                };
                let is_new = status == Status::Draft && chat.kit.is_none() && chat.release_error.is_none();
                // В узкой карточке кнопки встают друг под другом и тянутся на всю ширину.
                let now = is_new.then(|| {
                    ui::outlined("publish-now", "Опубликовать сейчас", cx)
                        .flex_grow(1.0)
                        .on_click(cx.listener(|view, _, _, cx| view.publish_now(cx)))
                });
                row.child(
                    div().flex_grow(1.0).flex().flex_wrap().justify_end().gap(px(8.0)).children(now).child(
                        ui::primary("approve", label, cx)
                            .when(is_new, |button| button.flex_grow(1.0))
                            .on_click(cx.listener(|view, _, _, cx| view.approve(cx))),
                    ),
                )
            }
        }
    }

    fn is_manual(&self, chat: &Chat, cx: &Context<Self>) -> bool {
        match &chat.kit {
            Some(kit) if chat.status == Status::Published => kit.is_manual,
            _ => is_manual(chat, hub(cx).settings.publishes),
        }
    }

    fn manual_line(&self, chat: &Chat, row: Div, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let note =
            |text: &'static str| div().flex_1().min_w(px(120.0)).text_color(c.dim).child(ui::text(text));
        let done = |text: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_color(c.ok)
                .child(ui::icon("check", 18.0, c.ok))
                .child(ui::text(text))
        };
        let is_same = chat.kit.as_ref().is_some_and(|kit| is_same(chat, kit, &self.versions));
        match chat.status {
            Status::Published => row.child(done("Вышел")),
            _ if chat.trouble.is_some() && is_same => row.hidden(),
            Status::Scheduled if is_same => row.child(note("Напомню в срок")).child(done("В расписании")),
            status => {
                let label = if status == Status::Scheduled {
                    "Заменить в расписании"
                } else {
                    "Поставить в расписание"
                };
                row.child(note("Напомню в срок")).child(
                    ui::primary("approve", label, cx)
                        .on_click(cx.listener(|view, _, _, cx| view.approve(cx))),
                )
            }
        }
    }

    /// Правый низ редактора: скачать, запланировать или заменить.
    pub fn release_corner(&self, is_tight: bool, cx: &mut Context<Self>) -> Option<Div> {
        let chat = self.chat()?;
        let c = colors(cx);
        let n = chat.version?;
        let scene = &self.versions.iter().find(|version| version.n == n)?.scene;
        let label = match scene.files().len() {
            _ if scene.is_video() => "Скачать видео".to_string(),
            1 => "Скачать картинку".to_string(),
            count => format!("Скачать все кадры: {count}"),
        };
        let icon = if self.saved == Some((chat.id, n, Download::All)) { "check" } else { "download" };
        let download = ui::square_button("download", icon, label, cx)
            .on_click(cx.listener(move |view, _, _, cx| view.save_files(n, Download::All, cx)));
        let corner = div().absolute().right(px(20.0)).flex().items_center().gap(px(8.0));
        // Пока пост правят, расписание ждёт, а скачать показанную версию можно.
        if chat.busy || !chat.draft.marks.is_empty() || self.field.is_some() {
            return Some(corner.child(download));
        }
        let has_card = chat.messages.contains(&Message::Release);
        Some(match (chat.status, &chat.kit) {
            (Status::Scheduled, Some(kit)) if kit.version != n => corner
                .child(
                    div()
                        .text_color(c.dim)
                        .whitespace_nowrap()
                        .map(|note| match scene.is_video() || is_tight {
                            // Внизу тесно или стоит плеер: подпись идёт строкой над кнопками.
                            true => note.absolute().right_0().bottom(px(42.0)),
                            false => note.mr(px(6.0)),
                        })
                        .child(ui::text(format!("В расписании версия {}", kit.version))),
                )
                .child(download)
                .child(
                    ui::primary("replace", "Заменить в расписании", cx)
                        .on_click(cx.listener(|view, _, _, cx| view.approve(cx))),
                ),
            (Status::Draft, _) if !has_card => corner.child(download).child(
                ui::primary("schedule", "Запланировать", cx)
                    .on_click(cx.listener(|view, _, _, cx| view.open_release(cx))),
            ),
            _ => corner.child(download),
        })
    }

    /// Из плашки «Пора выложить» уходит версия из расписания, а не та, что на экране.
    fn save_due(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.chat() else { return };
        let n = chat.kit.as_ref().map(|kit| kit.version).or(chat.version).unwrap_or(1);
        let Some(version) = self.versions.iter().find(|version| version.n == n) else { return };
        if chat.kit.as_ref().is_some_and(|kit| !kit.is_of(version)) {
            self.notice = Some(format!("Версия {n} уже другая, проверьте пост и поставьте его заново"));
            cx.notify();
            return;
        }
        self.save_files(n, Download::Due, cx);
    }

    /// Весь пост или один кадр. У карусели спрашиваем имя первого кадра, остальные ложатся рядом по номерам.
    pub fn save_files(&mut self, n: u32, from: Download, cx: &mut Context<Self>) {
        if !self.settle_hand(cx) {
            return;
        }
        let Some(chat) = self.chat() else { return };
        let Some(version) = self.versions.iter().find(|version| version.n == n) else { return };
        let scene = version.scene.clone();
        let (id, client) = (chat.id, chat.client_id);
        let mut names = scene.files();
        let ext = if scene.is_video() { "mp4" } else { "jpg" };
        let slide = match from {
            Download::Slide(i) => Some(i),
            _ => None,
        };
        let number = match slide {
            Some(i) => format!(" {}", i + 1),
            None if names.len() > 1 => " 1".to_string(),
            None => String::new(),
        };
        if let Some(i) = slide {
            let Some(one) = names.get(i).cloned() else { return };
            names = vec![one];
        }
        let name = format!("{}{number}.{ext}", chat.title.replace(['/', '\\'], "-"));
        // Прошлая неудача к этой попытке не относится.
        self.notice = None;
        cx.notify();
        let home = std::env::home_dir().unwrap_or_default();
        let asked = cx.prompt_for_new_path(&home, Some(&name));
        cx.spawn(async move |view, cx| {
            let asked = asked.await;
            let _ = view.update(cx, |view: &mut Self, cx| match asked {
                Ok(Ok(Some(path))) => {
                    // Пока окно было открыто, папки постов могли переименовать.
                    let store = &hub(cx).store;
                    let _ = store.relink(client);
                    let dir = store.version_dir(id, n);
                    let files: Vec<_> = names.iter().map(|name| dir.join(name)).collect();
                    match copy_as(&files, &path) {
                        Ok(()) => view.show_saved((id, n, from), cx),
                        Err(error) => {
                            view.notice = Some(format!("Файл не сохранился: {error}"));
                            cx.notify();
                        }
                    }
                }
                Ok(Err(error)) => {
                    let dir = hub(cx).store.version_dir(id, n);
                    let otherwise = if names.iter().all(|name| dir.join(name).is_file()) {
                        format!("Окно сохранения не открылось. Возьмите готовые файлы в папке {}", dir.display())
                    } else {
                        "Окно сохранения не открылось, и готовых файлов нет на месте. Верните недостающие файлы или папку туда, где они были".into()
                    };
                    view.no_dialog(&error, otherwise, cx);
                }
                _ => {}
            });
        })
        .detach();
    }

    /// Кнопка, с которой скачали, ненадолго это показывает.
    fn show_saved(&mut self, saved: (i64, u32, Download), cx: &mut Context<Self>) {
        self.saved = Some(saved);
        cx.notify();
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = view.update(cx, |view: &mut Self, cx| {
                if view.saved == Some(saved) {
                    view.saved = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn due_bar(&self, chat: &Chat, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let id = chat.id;
        let bar = div()
            .min_h(px(52.0))
            .p(px(9.0))
            .pl(px(14.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .rounded(px(10.0))
            .bg(c.stage);
        if self.place != Place::Chat(id) || self.tab != crate::app::Tab::Work {
            return bar
                .child(
                    div()
                        .flex_1()
                        .min_w(px(150.0))
                        .child(ui::text(format!("Пора выложить «{}»", chat.title))),
                )
                .child(
                    ui::primary("open-due", "Открыть", cx).on_click(
                        cx.listener(move |view, _, window, cx| view.go(Place::Chat(id), window, cx)),
                    ),
                );
        }
        let bar = bar.child(div().w_full().font_weight(FontWeight::MEDIUM).child(ui::text("Пора выложить")));
        let kit = chat.kit.clone().unwrap_or_default();
        let copy = |id: &'static str, label: &'static str, text: String| {
            let label = if self.copied == Some(id) { "Скопировано" } else { label };
            ui::outlined(id, label, cx).on_click(cx.listener(move |view, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                view.copied = Some(id);
                cx.notify();
            }))
        };
        // Пост поправили после постановки: сначала его надо заменить, иначе скопируется прежний.
        let is_same = is_same(chat, &kit, &self.versions);
        // Файлу важна только сама сборка: на экране может стоять другая версия.
        let has_file = self.versions.iter().any(|version| version.n == kit.version && kit.is_of(version));
        let is_saved = self.saved == Some((id, kit.version, Download::Due));
        let due_label = if is_saved { "Скачано" } else { "Скачать" };
        bar.when(has_file, |bar| {
            bar.child(
                ui::outlined("due-file", due_label, cx)
                    .on_click(cx.listener(|view, _, _, cx| view.save_due(cx))),
            )
        })
        .when(is_same && !kit.caption.is_empty(), |bar| {
            bar.child(copy("due-caption", "Скопировать подпись", kit.caption.clone()))
        })
        .when(is_same && !kit.comment.is_empty(), |bar| {
            bar.child(copy("due-comment", "Скопировать комментарий", kit.comment.clone()))
        })
        .child(ui::primary("due-done", "Пост вышел", cx).on_click(cx.listener(
            move |_, _, _, cx| {
                let _ = hub(cx).releases.done(id);
                cx.notify();
            },
        )))
    }

    /// Одна кнопка, которая чинит сбой.
    pub fn trouble_bar(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<Div> {
        let c = colors(cx);
        let trouble = chat.trouble.as_ref()?;
        if trouble.is_due {
            return Some(self.due_bar(chat, cx));
        }
        let id = chat.id;
        let is_comment = chat.comment_status == CommentStatus::Failed && chat.status == Status::Published;
        let is_past = chat.kit.as_ref().is_some_and(|kit| kit.at <= Local::now().timestamp());
        let is_silent = trouble.is_silent;
        let label = match (trouble.needs_login, is_comment, trouble.is_late) {
            _ if is_silent => "Проверить снова",
            (false, ..) if trouble.is_unknown => "Выложить ещё раз",
            (true, ..) if trouble.is_unknown => "Войти и проверить",
            (false, ..) if trouble.is_lost && !is_past => "Поставить снова",
            (false, ..) if trouble.is_lost => "Выложить сейчас",
            (true, false, _) => "Войти и выложить",
            (true, true, _) => "Войти и повторить",
            (_, true, _) => "Повторить комментарий",
            (.., true) => "Выложить сейчас",
            _ => "Повторить",
        };
        let needs_login = trouble.needs_login;
        let is_unknown = trouble.is_unknown;
        let login = self.login_of(chat.client_id);
        let is_waiting = needs_login && matches!(login, Some(LoginState::Waiting));
        let error = match login {
            Some(LoginState::Failed(error)) if needs_login => format!(" {error}"),
            _ => String::new(),
        };
        let buttons = div()
            .ml_auto()
            .flex()
            .items_center()
            .gap(px(10.0))
            .when(is_silent, |bar| {
                bar.child(ui::quiet("forget", "Убрать из плана", cx).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.notice = Some(match hub(cx).releases.forget(id) {
                            Ok(()) => "Убрал из плана. Если сервер заработает, пост может выйти".into(),
                            Err(error) => error.to_string(),
                        });
                        cx.notify();
                    },
                )))
            })
            .when(is_unknown, |bar| {
                bar.child(ui::outlined("is-out", "Пост вышел", cx).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.on_server(cx, move |hub, server| async move {
                            hub.releases.is_out(&server, id).await
                        });
                    },
                )))
            })
            .child(
                // Второй пост не должен быть самой заметной кнопкой.
                if is_unknown && !needs_login {
                    ui::outlined("repair", label, cx)
                } else {
                    ui::primary("repair", if is_waiting { "Жду вход в браузере" } else { label }, cx)
                }
                .on_click(cx.listener(move |view, _, _, cx| {
                    if is_silent {
                        sync(cx);
                    } else if needs_login {
                        view.login(true, Some(id), cx);
                    } else {
                        view.repeat(id, is_unknown, cx);
                    }
                })),
            );
        let text = format!("«{}»: {}.{error}", chat.title, trouble.text.trim_end_matches('.'));
        Some(
            div()
                .min_h(px(52.0))
                .pl(px(14.0))
                .pr(px(9.0))
                .py(px(9.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.0))
                .rounded(px(10.0))
                .bg(c.bad_soft)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(ui::icon("warning", 18.0, c.bad))
                        .child(div().flex_1().min_w_0().child(ui::text(text))),
                )
                .child(buttons),
        )
    }
}

fn copy_as(files: &[std::path::PathBuf], first: &std::path::Path) -> std::io::Result<()> {
    let stem = first.file_stem().unwrap_or_default().to_string_lossy();
    let stem = stem.trim_end_matches(" 1").to_owned();
    let ext = first.extension().unwrap_or_default().to_string_lossy().into_owned();
    for (i, file) in files.iter().enumerate() {
        let to = if i == 0 { first.into() } else { first.with_file_name(format!("{stem} {}.{ext}", i + 1)) };
        // Про замену первого файла человека спросило системное окно, про остальные — некому.
        if i > 0 && to.exists() {
            return Err(std::io::Error::other(format!("«{}» уже есть", to.display())));
        }
        std::fs::copy(file, to)?;
    }
    Ok(())
}

/// Одно поле стоит на экране один раз: пока текст правят в посте, в карточке он просто написан.
fn text_field(label: &'static str, input: &Entity<TextareaState>, is_elsewhere: bool, cx: &App) -> Div {
    let field = div().child(div().text_size(px(12.0)).text_color(colors(cx).dim).child(ui::text(label)));
    if is_elsewhere {
        return field.child(div().id(label).py(px(8.0)).child(ui::text(input.read(cx).value())));
    }
    field.child(
        Textarea::new(input)
            .aria_label(label)
            .appearance(false)
            .mx(px(-10.0))
            .text_size(px(14.0))
            .line_height(px(20.0)),
    )
}

fn needs_account(chat: &Chat) -> bool {
    chat.release_error.as_deref() == Some(NO_ACCOUNT)
}

fn is_same(chat: &Chat, kit: &Kit, versions: &[Version]) -> bool {
    chat.version == Some(kit.version)
        && versions.iter().all(|version| version.n != kit.version || kit.is_of(version))
        && chat.release_at.is_none_or(|at| at == kit.at)
        && chat.caption.trim() == kit.caption
        && chat.comment.trim() == kit.comment
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_that_was_swapped_must_be_approved_again() {
        let chat = Chat { version: Some(2), ..Chat::default() };
        let kit = Kit { version: 2, build: "моя".into(), ..Kit::default() };
        let of = |key: &str| [Version { n: 2, key: key.into(), ..Version::default() }];
        assert!(is_same(&chat, &kit, &of("моя")));
        assert!(!is_same(&chat, &kit, &of("чужая")));
    }

    #[test]
    fn carousel_frames_are_numbered_and_never_replace_a_file() {
        let dir = std::env::temp_dir().join(format!("lasysmm-frames-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<_> = ["a.jpg", "b.jpg"].map(|name| dir.join(name)).to_vec();
        files.iter().for_each(|file| std::fs::write(file, file.to_string_lossy().as_bytes()).unwrap());
        copy_as(&files, &dir.join("Шарф 1.jpg")).unwrap();
        assert_eq!(std::fs::read(dir.join("Шарф 2.jpg")).unwrap(), std::fs::read(&files[1]).unwrap());
        assert!(copy_as(&files, &dir.join("Шарф 1.jpg")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
