use futures::channel::oneshot;
use futures::future::{AbortHandle, abortable};
use gpui::{
    AnyElement, Context, Div, EventEmitter, FontWeight, SharedString, Stateful, Window, div, img, prelude::*,
    px, relative, rgb,
};
use gpui_base::ElementExt as _;
use gpui_component::input::Input;
use lasysmm_core::RUNTIME;
use lasysmm_core::login::Login;
use lasysmm_core::settings::{Search, openrouter};

use super::{SettingsView, Use, boxed};
use crate::assets::KNIT;
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Step {
    Service,
    Models,
    Search,
    Client,
}

pub(super) struct Signing {
    url: Option<String>,
    stop: AbortHandle,
}

pub struct Welcomed;

impl EventEmitter<Welcomed> for SettingsView {}

impl SettingsView {
    pub fn welcome(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(window, cx);
        view.go_to(if view.adding.is_some() { Step::Service } else { Step::Models });
        view
    }

    fn go_to(&mut self, step: Step) {
        self.step = Some(step);
        self.has_models_step |= step == Step::Models;
    }

    pub(super) fn step_after_service(&mut self, cx: &mut Context<Self>) {
        if self.step.is_none() {
            return;
        }
        let settings = &hub(cx).settings;
        let is_chosen = settings.agent.is_some() && settings.images.is_some();
        self.go_to(if is_chosen { Step::Search } else { Step::Models });
    }

    pub(super) fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.save_search_key(window, cx);
        if self.error.is_none() && hub(cx).settings.search != Search::Usual && !self.search_saved {
            self.error = Some("Впишите ключ или выберите обычный поиск".into());
        }
        if self.error.is_none() {
            cx.emit(Welcomed);
        }
        cx.notify();
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let is_checking = self.adding.as_ref().is_some_and(|adding| adding.is_checking);
        if self.signing.is_some() || is_checking {
            return;
        }
        self.set_trouble(None);
        let (link, opened) = oneshot::channel();
        let (login, stop) = abortable(async move {
            let login = Login::start().await?;
            let _ = link.send(login.url.clone());
            login.finish().await
        });
        let asked = RUNTIME.spawn(login);
        self.signing = Some(Signing { url: None, stop });
        cx.notify();
        cx.spawn(async move |view, cx| {
            if let Ok(url) = opened.await {
                let _ = view.update(cx, |view: &mut Self, cx| {
                    if let Some(signing) = &mut view.signing {
                        cx.open_url(&url);
                        signing.url = Some(url);
                        cx.notify();
                    }
                });
            }
            let key = match asked.await {
                Ok(Ok(key)) => key.map_err(|error| error.to_string()),
                Ok(Err(_)) => return,
                Err(_) => Err("Вход прервался".into()),
            };
            let _ = view.update(cx, |view: &mut Self, cx| {
                if view.signing.take().is_none() {
                    return;
                }
                cx.activate(true);
                match key {
                    Ok(key) => view.connect(openrouter(), key, cx),
                    Err(error) => view.set_trouble(Some(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_signing(&mut self, cx: &mut Context<Self>) {
        if let Some(signing) = self.signing.take() {
            signing.stop.abort();
        }
        cx.notify();
    }

    fn set_trouble(&mut self, error: Option<String>) {
        if let Some(adding) = &mut self.adding {
            adding.error = error;
        }
    }

    fn show_key_form(&mut self, is_shown: bool, is_other: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.has_key_form = is_shown;
        self.is_other = is_other;
        if let Some(adding) = &mut self.adding {
            adding.error = None;
            let address = if is_other { String::new() } else { openrouter() };
            adding.address.update(cx, |input, cx| input.set_value(address, window, cx));
            // Ключ одного сервиса не должен уйти на адрес другого.
            adding.key.update(cx, |input, cx| input.set_value("", window, cx));
            if is_shown {
                let first = if is_other { &adding.address } else { &adding.key };
                first.update(cx, |input, cx| input.focus(window, cx));
            }
        }
        cx.notify();
    }

    pub(super) fn welcome_page(&self, step: Step, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let mut steps = vec![Step::Service, Step::Models, Step::Search, Step::Client];
        steps.retain(|other| *other != Step::Models || self.has_models_step);
        let steps: Vec<Div> = steps
            .into_iter()
            .enumerate()
            .map(|(i, other)| self.welcome_step(i + 1, other, step, cx))
            .collect();
        let left = div()
            .id("welcome")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(30.0))
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_none().h(relative(0.13)))
            .child(
                div()
                    .w_full()
                    .max_w(px(460.0))
                    .flex_none()
                    .pb(px(30.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(28.0))
                            .line_height(px(36.0))
                            .font_weight(FontWeight::BOLD)
                            .child(ui::text("Посты для Инстаграма"))
                            .child(ui::text("через чат")),
                    )
                    .child(div().mt(px(10.0)).mb(px(32.0)).text_color(c.dim).child(ui::text(
                        "Напишите, о чём пост. Агент соберёт картинку и подпись, а вы нажмёте на то, что поправить.",
                    )))
                    .child(div().flex().flex_col().gap(px(20.0)).children(steps)),
            );
        div()
            .on_action(cx.listener(Self::close_models))
            .size_full()
            .flex()
            .child(left.contain_text_selection("steps"))
            .child(
                div()
                    .w(relative(0.5))
                    .flex_none()
                    .h_full()
                    .overflow_hidden()
                    .bg(c.stage)
                    .border_l_1()
                    .border_color(c.line)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(example(cx))
                    .contain_text_selection("example"),
            )
            .into_any_element()
    }

    fn welcome_step(&self, number: usize, step: Step, now: Step, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let is_now = step == now;
        let is_done = step < now;
        let is_openrouter = hub(cx).settings.services.iter().any(|service| service.url == openrouter());
        let title = match step {
            Step::Service if is_done && is_openrouter => "OpenRouter подключён",
            Step::Service if is_done => "Сервис подключён",
            Step::Service if self.is_other => "Подключите свой сервис",
            Step::Service => "Подключите OpenRouter",
            Step::Models if is_done => "Модели выбраны",
            Step::Models => "Выберите модели",
            Step::Search => "Выберите поиск",
            Step::Client => "Расскажите о первом клиенте",
        };
        let content = is_now.then(|| match step {
            Step::Service => self.welcome_service(cx),
            Step::Models => self.welcome_models(cx),
            Step::Search => self.welcome_search(cx),
            Step::Client => div(),
        });
        let mark = div()
            .size(px(26.0))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .font_weight(FontWeight::SEMIBOLD)
            .map(|mark| match (is_done, is_now) {
                (true, _) => mark.bg(c.track).child(ui::icon("check", 16.0, c.ok)),
                (_, true) => mark.bg(c.ink).text_color(c.paper).child(ui::text(number.to_string())),
                _ => mark
                    .border_1()
                    .border_color(c.border)
                    .text_color(c.dim)
                    .child(ui::text(number.to_string())),
            });
        let can_pay = step == Step::Service && is_done && is_openrouter;
        div().flex().gap(px(14.0)).child(mark).child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(16.0))
                        .map(|line| {
                            if is_now {
                                line.font_weight(FontWeight::SEMIBOLD)
                            } else {
                                line.text_color(c.dim)
                            }
                        })
                        .child(ui::text(title))
                        .when(can_pay, |line| {
                            line.child(
                                link("Пополнить счёт", "https://openrouter.ai/settings/credits", cx)
                                    .text_size(px(14.0))
                                    .text_color(c.ink),
                            )
                        }),
                )
                .children(content.map(|content| content.mt(px(4.0)).flex().flex_col().gap(px(10.0)))),
        )
    }

    fn welcome_service(&self, cx: &mut Context<Self>) -> Div {
        let Some(adding) = &self.adding else { return div() };
        let error = trouble(adding.error.as_ref(), cx);
        if let Some(signing) = &self.signing {
            return div()
                .child(note("Войдите в открывшемся окне браузера и разрешите доступ. Ключ придёт сам.", cx))
                .child(
                    buttons()
                        .child(ui::spinner(18.0, cx))
                        .child(div().flex_1().child(ui::text("Ждём вход")))
                        .children(signing.url.clone().map(|url| {
                            ui::quiet("again", "Открыть ещё раз", cx)
                                .on_click(move |_, _, cx| cx.open_url(&url))
                        }))
                        .child(
                            ui::quiet("stop", "Отмена", cx)
                                .on_click(cx.listener(|view, _, _, cx| view.stop_signing(cx))),
                        ),
                );
        }
        if !self.has_key_form {
            return div()
                .child(note(
                    "На нём работает агент: пишет тексты, рисует и сочиняет музыку. \
                     Аккаунт и оплата — на его сайте.",
                    cx,
                ))
                .children(error)
                .child(
                    buttons()
                        .child(
                            ui::primary(
                                "sign-in",
                                if adding.is_checking {
                                    "Проверяю…"
                                } else {
                                    "Войти через OpenRouter"
                                },
                                cx,
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.sign_in(cx))),
                        )
                        .when(!adding.is_checking, |row| {
                            row.child(ui::quiet("key", "Вписать ключ", cx).on_click(
                                cx.listener(|view, _, window, cx| {
                                    view.show_key_form(true, false, window, cx)
                                }),
                            ))
                        }),
                );
        }
        let is_other = self.is_other;
        div()
            .child(note(
                if is_other {
                    "Подойдёт любой, совместимый с OpenAI. Ключ останется в хранилище паролей вашей системы."
                } else {
                    "Ключ останется в хранилище паролей вашей системы."
                },
                cx,
            ))
            .when(is_other, |form| {
                form.child(boxed(Input::new(&adding.address).aria_label("Адрес").appearance(false), cx))
            })
            .child(boxed(Input::new(&adding.key).aria_label("Ключ").appearance(false), cx))
            .children(error)
            .child(
                buttons()
                    .child(
                        ui::primary(
                            "connect",
                            if adding.is_checking { "Проверяю…" } else { "Подключить" },
                            cx,
                        )
                        .on_click(cx.listener(|view, _, _, cx| view.add_service(cx))),
                    )
                    .when(!adding.is_checking, |row| {
                        row.child(
                            ui::quiet(
                                "browser",
                                if is_other {
                                    "Войти через OpenRouter"
                                } else {
                                    "Через браузер"
                                },
                                cx,
                            )
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.show_key_form(false, false, window, cx);
                                view.sign_in(cx);
                            })),
                        )
                        .when(!is_other, |row| {
                            row.child(div().flex_1()).child(ui::quiet("other", "Другой сервис", cx).on_click(
                                cx.listener(|view, _, window, cx| view.show_key_form(true, true, window, cx)),
                            ))
                        })
                    }),
            )
    }

    fn welcome_models(&self, cx: &mut Context<Self>) -> Div {
        let is_ready = hub(cx).settings.agent.is_some();
        let trouble_now = self.known.iter().find_map(|known| known.models.as_ref().err());
        div()
            .child(note("Без картинок и музыки можно начать, без модели чата нельзя.", cx))
            .child(self.model_row(Use::Agent, "Чат", cx))
            .child(self.model_row(Use::Images, "Картинки", cx))
            .child(self.model_row(Use::Music, "Музыка", cx))
            .child(self.model_row(Use::Voice, "Голос", cx))
            .children(trouble(trouble_now, cx))
            .child(
                buttons()
                    .child(div().when(!is_ready, |next| next.opacity(0.4)).child(
                        ui::primary("next", "Дальше", cx).on_click(cx.listener(move |view, _, _, cx| {
                            if is_ready {
                                view.go_to(Step::Search);
                                cx.notify();
                            }
                        })),
                    ))
                    .child(div().flex_1())
                    .child(ui::quiet("again", "Другой сервис", cx).on_click(cx.listener(
                        |view, _, window, cx| {
                            view.start_adding(window, cx);
                            view.go_to(Step::Service);
                            view.show_key_form(true, true, window, cx);
                        },
                    ))),
            )
    }

    fn welcome_search(&self, cx: &mut Context<Self>) -> Div {
        let keys_page = match hub(cx).settings.search {
            Search::Usual => None,
            Search::Brave => Some("https://api-dashboard.search.brave.com/app/keys"),
            Search::Exa => Some("https://dashboard.exa.ai/api-keys"),
        };
        div()
            .child(note("Агент ищет отзывы, конкурентов, события и референсы.", cx))
            .child(self.search_choice(cx))
            .children(
                keys_page.map(|_| {
                    boxed(Input::new(&self.search_key).aria_label("Ключ поиска").appearance(false), cx)
                }),
            )
            .child(self.search_note(cx))
            .children(trouble(self.error.as_ref(), cx))
            .child(
                buttons()
                    .child(
                        ui::primary("start", "Дальше", cx)
                            .on_click(cx.listener(|view, _, window, cx| view.finish(window, cx))),
                    )
                    .children(keys_page.map(|page| link("Получить ключ", page, cx))),
            )
    }
}

fn buttons() -> Div {
    div().mt(px(6.0)).flex().items_center().gap(px(8.0))
}

fn note(text: &'static str, cx: &Context<SettingsView>) -> Div {
    div().mb(px(4.0)).text_color(colors(cx).dim).child(ui::text(text))
}

fn trouble(error: Option<&String>, cx: &Context<SettingsView>) -> Option<Div> {
    error.map(|error| div().text_color(colors(cx).bad).child(ui::text(SharedString::from(error.clone()))))
}

fn link(label: &'static str, address: &'static str, cx: &Context<SettingsView>) -> Stateful<Div> {
    ui::quiet(label, label, cx).on_click(move |_, _, cx| cx.open_url(address))
}

/// Показывает, что получится: просьба, пост и правка меткой.
fn example(cx: &Context<SettingsView>) -> Div {
    let c = colors(cx);
    let said = || {
        div()
            .px(px(13.0))
            .py(px(9.0))
            .rounded(px(13.0))
            .rounded_br(px(4.0))
            .bg(c.bubble)
            .flex()
            .items_center()
            .gap(px(8.0))
    };
    let icons = |names: &[&str]| {
        div().flex().gap(px(14.0)).children(names.iter().map(|name| ui::icon(name, 22.0, c.ink)))
    };
    let picture = div()
        .relative()
        .h(px(290.0))
        .overflow_hidden()
        .child(img(KNIT).w_full().h(px(338.0)))
        .child(
            div()
                .absolute()
                .top(px(36.0))
                .left_0()
                .right_0()
                .flex()
                .flex_col()
                .items_center()
                .font_family("Unbounded")
                .font_weight(FontWeight::BOLD)
                .text_size(px(25.0))
                .line_height(px(32.0))
                .text_color(rgb(0xf3ead8))
                .child(ui::text("Зима"))
                .child(ui::text("без колючек")),
        )
        .child(div().absolute().top(px(22.0)).right(px(44.0)).child(ui::pin(1)));
    let post = div()
        .w(px(340.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(c.line)
        .bg(c.paper)
        .text_size(px(13.0))
        .line_height(px(18.0))
        .child(
            div()
                .h(px(48.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(28.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(0xd9573f))
                        .text_color(gpui::white())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("П"),
                )
                .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(ui::text("petlya.wool")))
                .child(ui::icon("dots", 20.0, c.ink)),
        )
        .child(picture)
        .child(
            div()
                .px(px(12.0))
                .pt(px(10.0))
                .pb(px(12.0))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(icons(&["heart", "comment", "plane"]))
                        .child(icons(&["bookmark"])),
                )
                .child(div().mt(px(8.0)).child(ui::text("Шарф, который не хочется снимать даже дома"))),
        );
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(12.0))
        .child(said().child(ui::text("пост про зимние шарфы, без скидок")))
        .child(post)
        .child(said().child(ui::pin(1)).child(ui::text("заголовок крупнее")))
}
