use gpui::{
    AnyElement, Context, Div, EventEmitter, FontWeight, SharedString, Stateful, Window, div, prelude::*, px,
    relative,
};
use gpui_component::input::Input;
use lasysmm_core::settings::{Search, openrouter};

use super::{SettingsView, Use, boxed};
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Service,
    Models,
    Search,
}

pub struct Welcomed;

impl EventEmitter<Welcomed> for SettingsView {}

impl SettingsView {
    pub fn welcome(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(window, cx);
        view.step = Some(if view.adding.is_some() { Step::Service } else { Step::Models });
        view
    }

    pub(super) fn step_after_service(&mut self, cx: &mut Context<Self>) {
        let settings = &hub(cx).settings;
        let is_chosen = settings.agent.is_some() && settings.images.is_some();
        self.step = self.step.map(|_| if is_chosen { Step::Search } else { Step::Models });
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

    fn use_other(&mut self, is_other: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_other = is_other;
        if let Some(adding) = &mut self.adding {
            adding.error = None;
            let address = if is_other { String::new() } else { openrouter() };
            adding.address.update(cx, |input, cx| input.set_value(address, window, cx));
            // Ключ одного сервиса не должен уйти на адрес другого.
            adding.key.update(cx, |input, cx| input.set_value("", window, cx));
            let first = if is_other { &adding.address } else { &adding.key };
            first.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn welcome_page(&self, step: Step, cx: &mut Context<Self>) -> AnyElement {
        let (title, note) = match step {
            Step::Service if self.is_other => (
                "Подключите свой сервис",
                "Подойдёт любой, совместимый с OpenAI. Ключ останется в хранилище паролей вашей системы.",
            ),
            Step::Service => (
                "Подключите OpenRouter",
                "Один ключ на тексты, картинки и музыку. Он останется в хранилище паролей вашей системы.",
            ),
            Step::Models => ("Выберите модели", "Без картинок и музыки можно начать, без агента нельзя."),
            Step::Search => ("Где искать", "Агент ищет отзывы, конкурентов, события и референсы."),
        };
        let content = match step {
            Step::Service => self.welcome_service(cx),
            Step::Models => self.welcome_models(cx),
            Step::Search => self.welcome_search(cx),
        };
        let c = colors(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_none().h(relative(0.33)))
            .child(
                div()
                    .w(px(480.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_center()
                            .text_size(px(28.0))
                            .line_height(px(36.0))
                            .font_weight(FontWeight::BOLD)
                            .child(title),
                    )
                    .child(div().mt(px(8.0)).mb(px(24.0)).text_center().text_color(c.dim).child(note))
                    .child(content.flex().flex_col().gap(px(10.0))),
            )
            .into_any_element()
    }

    fn welcome_service(&self, cx: &mut Context<Self>) -> Div {
        let Some(adding) = &self.adding else { return div() };
        let is_other = self.is_other;
        div()
            .when(is_other, |form| {
                form.child(boxed(Input::new(&adding.address).aria_label("Адрес").appearance(false), cx))
            })
            .child(boxed(Input::new(&adding.key).aria_label("Ключ").appearance(false), cx))
            .children(trouble(adding.error.as_ref(), cx))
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
                    .when(!is_other, |row| row.child(link("Получить ключ", "https://openrouter.ai/keys", cx)))
                    .child(div().flex_1())
                    .child(
                        ui::quiet(
                            "other",
                            if is_other {
                                "Вернуться к OpenRouter"
                            } else {
                                "Другой сервис"
                            },
                            cx,
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.use_other(!is_other, window, cx);
                        })),
                    ),
            )
    }

    fn welcome_models(&self, cx: &mut Context<Self>) -> Div {
        let is_ready = hub(cx).settings.agent.is_some();
        let trouble_now = self.known.iter().find_map(|known| known.models.as_ref().err());
        div()
            .child(self.model_row(Use::Agent, "Агент", cx))
            .child(self.model_row(Use::Images, "Картинки", cx))
            .child(self.model_row(Use::Music, "Музыка", cx))
            .children(trouble(trouble_now, cx))
            .child(
                buttons()
                    .child(
                        ui::primary("next", "Дальше", cx)
                            .when(!is_ready, |button| button.opacity(0.4))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if is_ready {
                                    view.step = Some(Step::Search);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(div().flex_1())
                    .child(ui::quiet("again", "Другой сервис", cx).on_click(cx.listener(
                        |view, _, window, cx| {
                            view.start_adding(window, cx);
                            view.step = Some(Step::Service);
                            view.use_other(true, window, cx);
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
                        ui::primary("start", "Начать", cx)
                            .on_click(cx.listener(|view, _, window, cx| view.finish(window, cx))),
                    )
                    .children(keys_page.map(|page| link("Получить ключ", page, cx))),
            )
    }
}

fn buttons() -> Div {
    div().mt(px(6.0)).flex().items_center().gap(px(8.0))
}

fn trouble(error: Option<&String>, cx: &Context<SettingsView>) -> Option<Div> {
    error.map(|error| div().text_color(colors(cx).bad).child(SharedString::from(error.clone())))
}

fn link(label: &'static str, address: &'static str, cx: &Context<SettingsView>) -> Stateful<Div> {
    ui::quiet(label, label, cx).on_click(move |_, _, cx| cx.open_url(address))
}
