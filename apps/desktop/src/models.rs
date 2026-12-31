use std::collections::{BTreeMap, BTreeSet};

use gpui::{
    Anchor, AnyElement, Context, Entity, SharedString, Window, anchored, deferred, div, point, prelude::*, px,
};
use gpui_component::input::{Input, InputState};
use lasysmm_core::RUNTIME;
use lasysmm_core::acp;
use lasysmm_core::llm::ModelInfo;
use lasysmm_core::settings::{AcpKind, AcpModel, Model, Models, Service};

use crate::app::{Menu, Workspace};
use crate::hub::{edit_settings, hub};
use crate::settings::{Known, Page, Use, ask_models, found};
use crate::theme::colors;
use crate::ui;

const TABS: [(Use, &str); 4] =
    [(Use::Agent, "Чат"), (Use::Images, "Картинки"), (Use::Video, "Видео"), (Use::Music, "Музыка")];

impl Use {
    fn chosen(self, models: &Models) -> Option<&Model> {
        match self {
            Self::Images => models.images.as_ref(),
            Self::Video => models.video.as_ref(),
            Self::Music => models.music.as_ref(),
            _ => models.agent.as_ref(),
        }
    }

    fn choose(self, models: &mut Models, model: Option<Model>, takes_images: bool) {
        match self {
            Self::Images => {
                models.edit = model.clone().filter(|_| takes_images);
                models.images = model;
            }
            Self::Video => models.video = model,
            Self::Music => models.music = model,
            _ => models.agent = model,
        }
    }
}

/// Списки моделей для меню: прежние видны, пока идут новые.
pub struct Catalog {
    filter: Entity<InputState>,
    pub known: Vec<Known>,
    /// Свежие списки уже показанных сервисов ждут следующего открытия.
    fresh: Vec<Known>,
    asking: Vec<String>,
    /// Адрес сервиса и почему его список не обновился.
    failed: Vec<(String, String)>,
    /// Модели агентов или почему их не узнать.
    agents: BTreeMap<AcpKind, Result<Vec<AcpModel>, String>>,
    /// Ответ поверх показанного списка ждёт следующего открытия.
    fresh_agents: BTreeMap<AcpKind, Result<Vec<AcpModel>, String>>,
    asking_agents: BTreeSet<AcpKind>,
}

impl Catalog {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Найти модель"));
        cx.observe(&filter, |_, _, cx| cx.notify()).detach();
        Self {
            filter,
            known: Vec::new(),
            fresh: Vec::new(),
            asking: Vec::new(),
            failed: Vec::new(),
            agents: BTreeMap::new(),
            fresh_agents: BTreeMap::new(),
            asking_agents: BTreeSet::new(),
        }
    }
}

impl Workspace {
    fn open_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_reel = self.scene().is_some_and(|scene| scene.is_video());
        self.menu = Some(Menu::Models(if is_reel { Use::Video } else { Use::Agent }));
        self.catalog.filter.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        for fresh in std::mem::take(&mut self.catalog.fresh) {
            let mut known = self.catalog.known.iter_mut();
            if let Some(known) = known.find(|known| known.service.url == fresh.service.url) {
                known.models = fresh.models;
            }
        }
        self.ask_catalog(cx);
        self.catalog.agents.append(&mut self.catalog.fresh_agents);
        if !is_reel {
            self.ask_agent(cx);
        }
        cx.notify();
    }

    /// Агента сменили при открытом меню: его модели ещё не спрашивали.
    pub fn ask_missing_agent(&mut self, cx: &mut Context<Self>) {
        let is_shown = matches!(self.menu, Some(Menu::Models(Use::Agent)));
        if is_shown && hub(cx).settings.acp.is_some_and(|kind| !self.catalog.agents.contains_key(&kind)) {
            self.ask_agent(cx);
        }
    }

    fn ask_agent(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = hub(cx).settings.acp else { return };
        if !self.catalog.asking_agents.insert(kind) {
            return;
        }
        // Прежнюю беду не показываем: идёт новая попытка.
        if self.catalog.agents.get(&kind).is_some_and(Result::is_err) {
            self.catalog.agents.remove(&kind);
        }
        let folder = hub(cx).store.root().join("acp");
        let asked = RUNTIME.spawn(async move { acp::models(kind, &folder).await });
        cx.spawn(async move |view, cx| {
            let models = match asked.await {
                Ok(models) => models.map_err(|error| error.to_string()),
                Err(_) => Err("Проверка прервалась".into()),
            };
            let _ = view.update(cx, |view: &mut Self, cx| {
                view.catalog.asking_agents.remove(&kind);
                // Строки не переезжают под курсором.
                let shown = matches!(view.catalog.agents.get(&kind), Some(Ok(_)));
                let lists = if shown { &mut view.catalog.fresh_agents } else { &mut view.catalog.agents };
                lists.insert(kind, models);
                cx.notify();
            });
        })
        .detach();
    }

    fn ask_catalog(&mut self, cx: &mut Context<Self>) {
        let services = hub(cx).settings.services.clone();
        self.catalog.known.retain(|known| services.contains(&known.service));
        for service in services {
            if self.catalog.asking.contains(&service.url) {
                continue;
            }
            self.catalog.failed.retain(|(url, _)| *url != service.url);
            self.catalog.asking.push(service.url.clone());
            let asked = RUNTIME.spawn(ask_models(service.url.clone()));
            cx.spawn(async move |view, cx| {
                let models = asked.await.unwrap_or_else(|_| Err("Проверка прервалась".into()));
                let _ = view.update(cx, |view: &mut Self, cx| view.learn_models(service, models, cx));
            })
            .detach();
        }
    }

    fn learn_models(
        &mut self,
        service: Service,
        models: Result<Vec<ModelInfo>, String>,
        cx: &mut Context<Self>,
    ) {
        let is_removed = !hub(cx).settings.services.contains(&service);
        let catalog = &mut self.catalog;
        catalog.asking.retain(|url| *url != service.url);
        if is_removed {
            return cx.notify();
        }
        match models {
            Err(error) => catalog.failed.push((service.url, error)),
            // Строки не переезжают: под курсором оказалась бы другая платная модель.
            models => match catalog.known.iter().find(|known| known.service.url == service.url) {
                Some(_) => catalog.fresh.push(Known { service, models }),
                None => catalog.known.push(Known { service, models }),
            },
        }
        cx.notify();
    }

    pub fn close_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn choose_model(
        &mut self,
        kind: Use,
        model: Option<Model>,
        takes_images: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_draft(cx, |draft| kind.choose(&mut draft.models, model, takes_images));
        self.close_models(window, cx);
    }

    /// Сначала то, что сменили в этом чате: в узком чате конец строки не виден.
    pub fn model_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = &hub(cx).settings;
        let own = settings.with(&self.draft().models);
        let changed = TABS[1..].iter().filter(|(kind, _)| kind.of(&own) != kind.of(settings));
        let chat = match own.acp {
            Some(kind) => Some(match settings.acp_models.get(&kind) {
                Some(model) => format!("{} · {}", kind.name(), model.name),
                None => kind.name().to_owned(),
            }),
            None => own.agent.as_ref().map(|model| model.name.clone()),
        };
        let names: Vec<String> = changed
            .filter_map(|(kind, _)| kind.of(&own))
            .map(|model| model.name.clone())
            .chain(chat)
            .collect();
        let label = if names.is_empty() { "Выбрать модель".into() } else { names.join(" · ") };
        let is_open = matches!(self.menu, Some(Menu::Models(_)));
        ui::picker("models", label, is_open, cx)
            .on_click(cx.listener(|view, _, window, cx| view.open_models(window, cx)))
            .into_any_element()
    }

    /// В новом чате под полем есть место, в остальных поле стоит у нижнего края.
    pub fn model_menu(&self, is_below: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Menu::Models(kind)) = self.menu else { return None };
        let c = colors(cx);
        let tabs = TABS.map(|(tab, label)| {
            ui::segment(label, label, tab == kind, cx).flex_1().px(px(4.0)).on_click(cx.listener(
                move |view, _, window, cx| {
                    view.menu = Some(Menu::Models(tab));
                    if tab == Use::Agent {
                        view.ask_agent(cx);
                    }
                    view.catalog.filter.update(cx, |input, cx| input.focus(window, cx));
                    cx.notify();
                },
            ))
        });
        let width = if self.is_split() {
            hub(cx).settings.chat_width.unwrap_or(440.0).clamp(360.0, 440.0) - 32.0
        } else {
            408.0
        };
        let menu = ui::menu(cx)
            .w(px(width))
            .child(ui::segments(cx).m(px(3.0)).children(tabs))
            .child({
                let filter = Input::new(&self.catalog.filter).aria_label("Найти модель").appearance(false);
                // Свой агент отвечает: искать нечего, но поле держит фокус, иначе буквы и Backspace попадут в пост.
                if kind == Use::Agent && hub(cx).settings.acp.is_some() {
                    div().h_0().overflow_hidden().opacity(0.0).child(filter)
                } else {
                    div().border_b_1().border_color(c.line).mb(px(4.0)).child(filter)
                }
            })
            .child(
                div().id("model-list").h(px(208.0)).overflow_y_scroll().children(self.model_rows(kind, cx)),
            )
            .on_mouse_down_out(cx.listener(|view, _, window, cx| {
                // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                cx.stop_propagation();
                view.close_models(window, cx);
            }));
        let (corner, shift) = if is_below {
            (Anchor::TopLeft, point(px(40.0), px(10.0)))
        } else {
            (Anchor::BottomLeft, point(px(0.0), px(-6.0)))
        };
        let place = div().absolute().left_0().map(|at| if is_below { at.bottom_0() } else { at.top_0() });
        let menu = anchored().anchor(corner).offset(shift).snap_to_window_with_margin(px(8.0)).child(menu);
        Some(place.child(deferred(menu).with_priority(1)).into_any_element())
    }

    fn model_rows(&self, kind: Use, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = colors(cx);
        let settings = &hub(cx).settings;
        if kind == Use::Agent
            && let Some(acp) = settings.acp
        {
            return self.agent_rows(acp, cx);
        }
        let words = self.catalog.filter.read(cx).value().to_lowercase();
        let own = settings.with(&self.draft().models);
        // Модель убранного сервиса не работает, галочка у неё обманула бы.
        let chosen = kind.chosen(&self.draft().models).filter(|model| kind.of(&own) == Some(*model)).cloned();
        let common = match kind.of(settings) {
            Some(_) if kind == Use::Images && !settings.images_by.is_empty() => "Разные".into(),
            Some(model) => model.name.clone(),
            None => "Не выбрана".into(),
        };
        let has_services = !settings.services.is_empty();
        let row = |id: SharedString, name: String, note: String, is_on: bool, cx: &Context<Self>| {
            ui::menu_item(id, format!("{name}, {note}"), cx)
                .aria_selected(is_on)
                .child(div().flex_1().truncate().child(ui::text(name)))
                .child(div().flex_none().text_size(px(13.0)).text_color(c.dim).child(ui::text(note)))
                .child(
                    div()
                        .w(px(16.0))
                        .flex_none()
                        .when(is_on, |slot| slot.child(ui::icon("check", 16.0, c.ink))),
                )
        };
        let mut rows = Vec::new();
        if words.trim().is_empty() {
            let name = "Как в настройках".to_owned();
            rows.push(
                row("common-model".into(), name, common, chosen.is_none(), cx)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.choose_model(kind, None, false, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        let before = rows.len();
        for (model, info, note) in found(&self.catalog.known, settings.services.len(), kind, &words).take(60)
        {
            let is_on = chosen
                .as_ref()
                .is_some_and(|chosen| (&chosen.service, &chosen.id) == (&model.service, &model.id));
            let takes_images = info.takes_images;
            rows.push(
                row(format!("{} {}", model.service, model.id).into(), model.name.clone(), note, is_on, cx)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.choose_model(kind, Some(model.clone()), takes_images, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        let say = |text: SharedString| div().flex_1().min_w_0().text_color(c.dim).child(ui::text(text));
        let line = || div().p(px(10.0)).flex().items_center().gap(px(10.0));
        let is_here = |url: &str| settings.services.iter().any(|service| service.url == url);
        let troubles: Vec<_> =
            self.catalog.failed.iter().filter(|(url, _)| is_here(url)).map(|(_, why)| why.as_str()).collect();
        let is_unknown = |url: &String| !self.catalog.known.iter().any(|known| known.service.url == *url);
        if !has_services {
            let open = ui::quiet("open-settings", "Открыть настройки", cx).on_click(cx.listener(
                |view, _, window, cx| {
                    view.close_models(window, cx);
                    crate::settings::open(Some(Page::Connections), cx);
                },
            ));
            rows.push(line().child(say("Сначала подключите сервис".into())).child(open).into_any_element());
        } else if self.catalog.asking.iter().any(is_unknown) {
            let text = say("Загружаю модели".into());
            rows.push(line().child(ui::spinner(16.0, cx)).child(text).into_any_element());
        } else if !troubles.is_empty() {
            let again = ui::quiet("ask-models", "Повторить", cx).on_click(cx.listener(|view, _, _, cx| {
                view.ask_catalog(cx);
                cx.notify();
            }));
            let text = say(troubles.join(". ").into()).text_color(c.bad);
            rows.push(line().child(text).child(again).into_any_element());
        } else if rows.len() == before {
            rows.push(line().child(say("Такой модели нет".into())).into_any_element());
        }
        rows
    }

    /// Модели самого агента: первая строка — не выбирать за него.
    fn agent_rows(&self, kind: AcpKind, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = colors(cx);
        let chosen = hub(cx).settings.acp_models.get(&kind).map(|model| model.id.clone());
        let listed = match self.catalog.agents.get(&kind) {
            Some(Ok(models)) => models,
            Some(Err(why)) => {
                let open = ui::outlined("open-settings", "Открыть настройки", cx).on_click(cx.listener(
                    |view, _, window, cx| {
                        view.close_models(window, cx);
                        crate::settings::open(Some(Page::Models), cx);
                    },
                ));
                let trouble = div()
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(10.0))
                    .child(div().text_color(c.bad).child(ui::text(why.clone())))
                    .child(open);
                return vec![trouble.into_any_element()];
            }
            None => {
                let line = div().p(px(10.0)).flex().items_center().gap(px(10.0));
                let text = div().text_color(c.dim).child(ui::text("Загружаю модели"));
                return vec![line.child(ui::spinner(16.0, cx)).child(text).into_any_element()];
            }
        };
        let own = AcpModel { id: String::new(), name: format!("Как решит {}", kind.name()) };
        std::iter::once(&own)
            .chain(listed)
            .map(|model| {
                let pick = (!model.id.is_empty()).then(|| model.clone());
                let is_on = chosen.as_deref() == pick.as_ref().map(|model| model.id.as_str());
                let id = SharedString::from(format!("acp-model {}", model.id));
                ui::menu_item(id, model.name.clone(), cx)
                    .aria_selected(is_on)
                    .child(div().flex_1().truncate().child(ui::text(model.name.clone())))
                    .child(
                        div()
                            .w(px(16.0))
                            .flex_none()
                            .when(is_on, |slot| slot.child(ui::icon("check", 16.0, c.ink))),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        let pick = pick.clone();
                        edit_settings(cx, |settings| {
                            match pick {
                                Some(model) => settings.acp_models.insert(kind, model),
                                None => settings.acp_models.remove(&kind),
                            };
                        });
                        view.close_models(window, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }
}
