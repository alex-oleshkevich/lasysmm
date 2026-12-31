use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, FontWeight, SharedString, Subscription,
    Window, WindowBounds, WindowDecorations, WindowHandle, WindowOptions, deferred, div, prelude::*, px,
    size,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::{Root, TitleBar};
use lasysmm_core::llm::{self, ModelInfo};
use lasysmm_core::memory::{Field, Hold};
use lasysmm_core::release::{Server, key_name, waits_on_server};
use lasysmm_core::settings::{
    AcpKind, ImageKind, Model, Search, Service, Settings, Theme, openrouter, service_url,
};
use lasysmm_core::{RUNTIME, keys};

use crate::app::{CloseSettings, Escape, titlebar};
use crate::hub::{edit_settings, hub};
use crate::theme::{self, colors};
use crate::ui;

mod spend;
mod welcome;

pub use welcome::Welcomed;

struct Opened(WindowHandle<Root>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Form,
    Memory,
    Spend,
}

impl gpui::Global for Opened {}

pub fn open(cx: &mut App) {
    if let Some(opened) = cx.try_global::<Opened>() {
        let opened = opened.0;
        if opened.update(cx, |_, window, _| window.activate_window()).is_ok() {
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(620.0), px(780.0)), cx);
    let options = WindowOptions {
        titlebar: Some(titlebar(48.0)),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(560.0), px(480.0))),
        app_id: Some("lasysmm".into()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    let opening = cx.open_window(options, |window, cx| {
        window.set_window_title("Настройки");
        let view = cx.new(|cx| SettingsView::new(window, cx));
        let focus = view.read(cx).focus.clone();
        // Без фокуса окно не слышит сочетаний клавиш.
        if window.focused(cx).is_none() {
            focus.focus(window, cx);
        }
        let closing = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = closing.update(cx, |view, cx| view.save_search_key(window, cx));
            true
        });
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |cx| match opening.await {
        Ok(window) => cx.update(|cx| cx.set_global(Opened(window))),
        Err(error) => tracing::error!(error = format!("{error:#}"), "настройки не открылись"),
    })
    .detach();
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Agent,
    Images,
    Kind(ImageKind),
    Video,
    Music,
    Voice,
}

const IMAGE_KINDS: [(ImageKind, &str); 5] = [
    (ImageKind::Photo, "Фотореализм"),
    (ImageKind::Illustration, "Иллюстрации"),
    (ImageKind::Art, "Арт"),
    (ImageKind::Poster, "Постеры"),
    (ImageKind::Edit, "Правка фото"),
];

impl Use {
    pub fn of(self, settings: &Settings) -> Option<&Model> {
        match self {
            Self::Agent => settings.agent.as_ref(),
            Self::Images => settings.images.as_ref(),
            Self::Kind(kind) => settings.images_by.get(&kind),
            Self::Video => settings.video.as_ref(),
            Self::Music => settings.music.as_ref(),
            Self::Voice => settings.voice.as_ref(),
        }
    }

    fn set(self, settings: &mut Settings, model: Option<Model>) {
        match self {
            Self::Agent => settings.agent = model,
            Self::Images => settings.images = model,
            Self::Kind(kind) => {
                settings.images_by.remove(&kind);
                settings.images_by.extend(model.map(|model| (kind, model)));
            }
            Self::Video => settings.video = model,
            Self::Music => settings.music = model,
            Self::Voice => settings.voice = model,
        }
    }

    fn suits(self, model: &ModelInfo) -> bool {
        match self {
            Self::Agent => model.makes_text,
            Self::Kind(ImageKind::Edit) => model.makes_images && model.takes_images,
            Self::Images | Self::Kind(_) => model.makes_images,
            Self::Video => model.makes_video && model.takes_images,
            Self::Music => model.makes_audio,
            Self::Voice => model.makes_transcripts,
        }
    }
}

struct Adding {
    address: Entity<InputState>,
    key: Entity<InputState>,
    is_checking: bool,
    error: Option<String>,
    _listen: Vec<Subscription>,
}

pub struct Known {
    pub service: Service,
    pub models: Result<Vec<ModelInfo>, String>,
}

pub async fn ask_models(url: String) -> Result<Vec<ModelInfo>, String> {
    let key = keys::read(&url)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Ключа нет в хранилище паролей".to_owned())?;
    llm::models(&url, &key).await.map_err(|error| error.to_string())
}

/// Название сервиса нужно, только когда их несколько.
fn model_note(services: usize, service: &Service, price: Option<&str>) -> String {
    let name = (services > 1).then_some(service.name.as_str());
    price.into_iter().chain(name).collect::<Vec<_>>().join(" · ")
}

/// Подходящие модели, в названии которых есть все слова, и что написать рядом с каждой.
pub fn found<'a>(
    known: &'a [Known],
    services: usize,
    kind: Use,
    words: &'a str,
) -> impl Iterator<Item = (Model, &'a ModelInfo, String)> {
    let all =
        known.iter().flat_map(|known| known.models.iter().flatten().map(move |info| (&known.service, info)));
    all.filter(move |(_, info)| {
        let name = format!("{} {}", info.name, info.id).to_lowercase();
        kind.suits(info) && words.split_whitespace().all(|word| name.contains(word))
    })
    .map(move |(service, info)| {
        let model = Model { service: service.url.clone(), id: info.id.clone(), name: info.name.clone() };
        (model, info, model_note(services, service, info.price.as_deref()))
    })
}

fn still_waits(n: usize) -> String {
    format!("На прежнем сервере ждут посты: {n}. Сначала уберите их из расписания")
}

pub struct SettingsView {
    step: Option<welcome::Step>,
    is_other: bool,
    has_models_step: bool,
    has_key_form: bool,
    signing: Option<welcome::Signing>,
    page: Page,
    spend: spend::View,
    adding: Option<Adding>,
    known: Vec<Known>,
    /// Сервис, про который спросили «Убрать?»: вместе с ним стирается ключ.
    removing: Option<String>,
    picking: Option<(Use, Entity<InputState>, Subscription)>,
    search_key: Entity<InputState>,
    search_saved: bool,
    server: Entity<InputState>,
    server_key: Entity<InputState>,
    server_state: Option<Result<(), String>>,
    memory: Entity<TextareaState>,
    /// Пока курсор в поле общей памяти.
    memory_hold: Option<Hold>,
    error: Option<String>,
    focus: FocusHandle,
    _listen: Vec<Subscription>,
}

impl SettingsView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = hub(cx).settings.clone();
        let shared = hub(cx).store.shared();
        let search_key = cx.new(|cx| InputState::new(window, cx).masked(true));
        let address = settings.server.clone().unwrap_or_default();
        let server = cx
            .new(|cx| InputState::new(window, cx).placeholder("Адрес своего сервера").default_value(address));
        let server_key = cx.new(|cx| {
            let has_key = settings.server.as_ref().is_some_and(|url| has_key(&key_name(url)));
            let hint = if has_key {
                "••••••••••••••••"
            } else {
                "Ключ сервера"
            };
            InputState::new(window, cx).masked(true).placeholder(hint)
        });
        let memory = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Правила для всех клиентов. Например: без смайлов")
                .default_value(shared)
        });
        let listen = vec![
            cx.subscribe_in(&search_key, window, |view, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } if view.step.is_some() => view.finish(window, cx),
                InputEvent::PressEnter { .. } | InputEvent::Blur => view.save_search_key(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&server, window, |view, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    view.save_server(window, cx);
                }
            }),
            cx.subscribe_in(&server_key, window, |view, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    view.save_server(window, cx);
                }
            }),
            cx.subscribe(&memory, |view, memory, event, cx| {
                // Пока курсор в поле, память из разговоров ждёт: запись из поля затёрла бы её.
                match event {
                    InputEvent::Focus => view.memory_hold = Some(hub(cx).agents.hold(Field::Shared)),
                    InputEvent::Blur => view.memory_hold = None,
                    InputEvent::Change => hub(cx).agents.watch().typed(),
                    _ => {}
                }
                if matches!(event, InputEvent::Change) {
                    let text = memory.read(cx).value().to_string();
                    if let Err(error) = hub(cx).store.save_shared(&text) {
                        view.error = Some(format!("Память не сохранилась: {error}"));
                    }
                }
            }),
            cx.observe_window_activation(window, |view, window, cx| {
                if window.is_window_active() {
                    view.reread_memory(window, cx);
                    // Окно могли оставить на ночь: «Сегодня» уже другое.
                    if view.page == Page::Spend {
                        view.refresh_spend(cx);
                    }
                }
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                let choice = hub(cx).settings.theme;
                theme::apply(choice, window.appearance(), cx);
            }),
            cx.on_focus_lost(window, |view, window, cx| {
                if view.step.is_none() {
                    view.focus.focus(window, cx);
                }
            }),
        ];
        // Правило могли добавить из чата или другим редактором, пока окно открыто.
        let mut changes = hub(cx).store.watch();
        cx.spawn_in(window, async move |view, cx| {
            while changes.changed().await.is_ok() {
                let synced = view.update_in(cx, |view: &mut Self, window, cx| {
                    view.reread_memory(window, cx);
                    if view.page == Page::Spend {
                        view.refresh_spend(cx);
                    }
                });
                if synced.is_err() {
                    return;
                }
            }
        })
        .detach();
        let mut view = Self {
            step: None,
            is_other: false,
            has_models_step: false,
            has_key_form: false,
            signing: None,
            page: Page::Form,
            spend: spend::View::now(),
            adding: None,
            known: Vec::new(),
            removing: None,
            picking: None,
            search_key,
            search_saved: false,
            server,
            server_key,
            server_state: None,
            memory,
            memory_hold: None,
            error: None,
            focus: cx.focus_handle(),
            _listen: listen,
        };
        view.search_saved = settings.search.key_name().is_some_and(has_key);
        view.refresh_search_hint(window, cx);
        view.save_server(window, cx);
        if settings.services.is_empty() {
            view.start_adding(window, cx);
        }
        for service in settings.services {
            view.learn(service, cx);
        }
        view
    }

    fn reread_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shared = hub(cx).store.shared();
        if self.memory.read(cx).value() != shared {
            self.memory.update(cx, |input, cx| input.set_value(shared, window, cx));
        }
    }

    fn learn(&mut self, service: Service, cx: &mut Context<Self>) {
        let asked = RUNTIME.spawn(ask_models(service.url.clone()));
        cx.spawn(async move |view, cx| {
            let models = asked.await.unwrap_or_else(|_| Err("Проверка прервалась".into()));
            let _ = view.update(cx, |view: &mut Self, cx| {
                view.known.retain(|known| known.service.url != service.url);
                view.known.push(Known { service, models });
                cx.notify();
            });
        })
        .detach();
    }

    fn start_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_first = hub(cx).settings.services.iter().all(|service| service.url != openrouter());
        let address = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("Адрес, например openrouter.ai/api/v1");
            if is_first {
                input.default_value(openrouter().trim_start_matches("https://").to_owned())
            } else {
                input
            }
        });
        let key = cx.new(|cx| InputState::new(window, cx).placeholder("Ключ").masked(true));
        let listen = [&address, &key]
            .map(|input| {
                cx.subscribe_in(input, window, |view, _, event, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        view.add_service(cx);
                    }
                })
            })
            .into();
        if is_first { &key } else { &address }.update(cx, |input, cx| input.focus(window, cx));
        self.adding = Some(Adding { address, key, is_checking: false, error: None, _listen: listen });
        cx.notify();
    }

    fn add_service(&mut self, cx: &mut Context<Self>) {
        let Some(adding) = &mut self.adding else { return };
        if adding.is_checking {
            return;
        }
        let address = adding.address.read(cx).value().to_string();
        let key = keys::clean(&adding.key.read(cx).value());
        let url = match (service_url(&address), key.is_some()) {
            (Err(error), _) => Err(error.to_string()),
            (Ok(_), false) => Err("Впишите ключ".into()),
            (Ok(url), true) => Ok(url),
        };
        cx.notify();
        let (url, key) = match url {
            Ok(url) => (url, key.unwrap_or_default()),
            Err(error) => {
                adding.error = Some(error);
                return;
            }
        };
        self.connect(url, key, cx);
    }

    fn connect(&mut self, url: String, key: String, cx: &mut Context<Self>) {
        if let Some(adding) = &mut self.adding {
            adding.is_checking = true;
            adding.error = None;
        }
        let (asked_url, asked_key) = (url.clone(), key.clone());
        let asked = RUNTIME.spawn(async move { llm::models(&asked_url, &asked_key).await });
        cx.spawn(async move |view, cx| {
            let models = match asked.await {
                Ok(models) => models.map_err(|error| error.to_string()),
                Err(_) => Err("Проверка прервалась".into()),
            };
            let saved = match models {
                Ok(models) => {
                    let url = url.clone();
                    cx.background_spawn(async move {
                        keys::save(&url, &key).map(|()| models).map_err(|error| error.to_string())
                    })
                    .await
                }
                Err(error) => Err(error),
            };
            let _ = view.update(cx, |view: &mut Self, cx| view.added(url, saved, cx));
        })
        .detach();
    }

    fn added(&mut self, url: String, saved: Result<Vec<ModelInfo>, String>, cx: &mut Context<Self>) {
        cx.notify();
        let models = match saved {
            Ok(models) => models,
            Err(error) => {
                if let Some(adding) = &mut self.adding {
                    adding.is_checking = false;
                    adding.error = Some(error);
                }
                return;
            }
        };
        self.adding = None;
        let service = Service { name: service_name(&url), url };
        edit_settings(cx, |settings| {
            settings.services.retain(|other| other.url != service.url);
            settings.services.push(service.clone());
            if service.url == openrouter() {
                suggest(settings, &service, &models);
            }
        });
        self.known.retain(|known| known.service.url != service.url);
        self.known.push(Known { service, models: Ok(models) });
        self.step_after_service(cx);
    }

    fn remove_service(&mut self, url: String, cx: &mut Context<Self>) {
        self.known.retain(|known| known.service.url != url);
        edit_settings(cx, |settings| {
            settings.services.retain(|service| service.url != url);
            settings.images_by.retain(|_, model| model.service != url);
            for kind in [Use::Agent, Use::Images, Use::Video, Use::Music, Use::Voice] {
                if kind.of(settings).is_some_and(|model| model.service == url) {
                    kind.set(settings, None);
                }
            }
        });
        cx.background_spawn(async move {
            if let Err(error) = keys::delete(&url) {
                tracing::warn!(%error, "ключ не удалился");
            }
        })
        .detach();
        cx.notify();
    }

    fn save_search_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = keys::clean(&self.search_key.read(cx).value()) else { return };
        let Some(name) = hub(cx).settings.search.key_name() else { return };
        match keys::save(name, &key) {
            Ok(()) => {
                self.search_saved = true;
                self.error = None;
                self.search_key.update(cx, |input, cx| input.set_value("", window, cx));
                self.refresh_search_hint(window, cx);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    /// Проверяется сразу: пост в расписании без живого сервера не выйдет.
    fn save_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.server.read(cx).value().trim().to_owned();
        let typed = keys::clean(&self.server_key.read(cx).value());
        cx.notify();
        if address.is_empty() {
            self.server_state = None;
            if hub(cx).settings.server.is_some() {
                match self.waiting(cx) {
                    0 => edit_settings(cx, |settings| settings.server = None),
                    n => self.server_state = Some(Err(still_waits(n))),
                }
            }
            return;
        }
        let url = match service_url(&address) {
            Ok(url) => url,
            Err(error) => {
                self.server_state = Some(Err(error.to_string()));
                return;
            }
        };
        let name = key_name(&url);
        let Some(key) = typed.clone().or_else(|| keys::read(&name).ok().flatten()) else {
            self.server_state = Some(Err("Впишите ключ сервера".into()));
            return;
        };
        self.server_state = None;
        let server = Server::new(&url, &key);
        let waiting = self.waiting(cx);
        let old = hub(cx).settings.server.clone().filter(|old| *old != url && waiting > 0);
        let asked = RUNTIME.spawn(async move {
            // Живой прежний сервер выпустит свои посты сам, на новом они вышли бы второй раз.
            if let Some(old) = old.and_then(|old| Server::of(Some(&old)).ok())
                && old.accounts().await.is_ok()
            {
                anyhow::bail!(still_waits(waiting));
            }
            server.accounts().await
        });
        cx.spawn_in(window, async move |view, cx| {
            let checked = asked.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Проверка прервалась")));
            let _ = view.update_in(cx, |view, window, cx| {
                let saved =
                    checked.and_then(|_| if typed.is_some() { keys::save(&name, &key) } else { Ok(()) });
                if saved.is_ok() {
                    view.server_key.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                        input.set_placeholder("••••••••••••••••", window, cx);
                    });
                    if hub(cx).settings.server.as_ref() != Some(&url) {
                        edit_settings(cx, |settings| settings.server = Some(url));
                    }
                }
                view.server_state = Some(saved.map_err(|error| error.to_string()));
                cx.notify();
            });
        })
        .detach();
    }

    fn waiting(&self, cx: &Context<Self>) -> usize {
        hub(cx).store.chats().unwrap_or_default().iter().filter(|chat| waits_on_server(chat)).count()
    }

    fn refresh_search_hint(&self, window: &mut Window, cx: &mut Context<Self>) {
        let hint =
            if self.search_saved { "••••••••••••••••" } else { "Ключ" };
        self.search_key.update(cx, |input, cx| input.set_placeholder(hint, window, cx));
    }

    fn set_search(&mut self, search: Search, window: &mut Window, cx: &mut Context<Self>) {
        edit_settings(cx, |settings| settings.search = search);
        self.search_saved = search.key_name().is_some_and(has_key);
        self.error = None;
        self.refresh_search_hint(window, cx);
        cx.notify();
    }

    fn services(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let row = || div().min_h(px(44.0)).px(px(14.0)).flex().items_center().gap(px(12.0));
        let rows: Vec<AnyElement> = hub(cx)
            .settings
            .services
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, service)| {
                let known = self.known.iter().find(|known| known.service.url == service.url);
                let state = match known.map(|known| &known.models) {
                    None => ui::spinner(16.0, cx).into_any_element(),
                    Some(Ok(_)) => ui::icon("check", 18.0, c.ok).into_any_element(),
                    Some(Err(error)) => div()
                        .text_size(px(13.0))
                        .text_color(c.bad)
                        .child(ui::text(error.clone()))
                        .into_any_element(),
                };
                let url = service.url.clone();
                row()
                    .id(("service", i))
                    .group("service")
                    .border_b_1()
                    .border_color(c.line)
                    .child(
                        div()
                            .w(px(110.0))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::text(service.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(c.dim)
                            .child(ui::text(service.url.split("://").last().unwrap_or_default().to_owned())),
                    )
                    .child(if self.removing.as_ref() == Some(&url) {
                        ui::quiet(("remove-yes", i), "Убрать вместе с ключом", cx)
                            .text_color(c.bad)
                            .on_click(cx.listener(move |view, _, _, cx| view.remove_service(url.clone(), cx)))
                    } else {
                        ui::icon_button(("remove-service", i), "trash", "Убрать сервис", cx)
                            .invisible()
                            .group_hover("service", |style| style.visible())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.removing = Some(url.clone());
                                cx.notify();
                            }))
                    })
                    .child(state)
                    .into_any_element()
            })
            .collect();
        let last = match &self.adding {
            None => row()
                .id("add-service")
                .cursor_pointer()
                .rounded_b(px(10.0))
                .hover(|style| style.bg(c.stage))
                .font_weight(FontWeight::MEDIUM)
                .child(ui::text("Добавить сервис"))
                .on_click(cx.listener(|view, _, window, cx| view.start_adding(window, cx)))
                .into_any_element(),
            Some(adding) => div()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(boxed(Input::new(&adding.address).aria_label("Адрес").appearance(false), cx))
                .child(boxed(Input::new(&adding.key).aria_label("Ключ").appearance(false), cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            ui::primary(
                                "connect",
                                if adding.is_checking {
                                    "Проверяю…"
                                } else {
                                    "Подключить"
                                },
                                cx,
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.add_service(cx))),
                        )
                        .child(div().flex_1().text_color(c.bad).children(adding.error.clone().map(ui::text))),
                )
                .into_any_element(),
        };
        div().rounded(px(10.0)).border_1().border_color(c.line).children(rows).child(last)
    }

    fn model_row(&self, kind: Use, label: &'static str, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let settings = hub(cx).settings.clone();
        let chosen = kind.of(&settings).cloned();
        let note = chosen.as_ref().and_then(|model| {
            let service = settings.services.iter().find(|service| service.url == model.service)?;
            let known = self.known.iter().find(|known| known.service.url == model.service);
            let found =
                known.and_then(|known| known.models.iter().flatten().find(|info| info.id == model.id));
            Some(model_note(settings.services.len(), service, found.and_then(|info| info.price.as_deref())))
        });
        let picking = self.picking.as_ref().filter(|(picked, ..)| *picked == kind);
        let list = picking.map(|(_, filter, _)| self.model_list(kind, filter, cx));
        line(label).child(
            div()
                .relative()
                .flex_1()
                .child(
                    div()
                        .id(label)
                        .h(px(36.0))
                        .px(px(12.0))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(c.border)
                        .cursor_pointer()
                        .child(match &chosen {
                            Some(model) => {
                                div().font_weight(FontWeight::MEDIUM).child(ui::text(model.name.clone()))
                            }
                            None => div().text_color(c.dim).child(ui::text(match kind {
                                Use::Kind(_) => "Как для картинок",
                                _ => "Не выбрана",
                            })),
                        })
                        .child(
                            div().flex_1().text_size(px(13.0)).text_color(c.dim).children(note.map(ui::text)),
                        )
                        .child(ui::icon("chevron-down", 16.0, c.ink))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.pick(kind, window, cx);
                        })),
                )
                .children(list),
        )
    }

    fn pick(&mut self, kind: Use, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.picking.take().is_some_and(|(picked, ..)| picked == kind) {
            return;
        }
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Найти модель"));
        filter.update(cx, |input, cx| input.focus(window, cx));
        let listen = cx.subscribe(&filter, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.picking = Some((kind, filter, listen));
    }

    fn close_models(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        self.picking = None;
        cx.notify();
    }

    fn model_list(&self, kind: Use, filter: &Entity<InputState>, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let words = filter.read(cx).value().to_lowercase();
        let items: Vec<AnyElement> = found(&self.known, hub(cx).settings.services.len(), kind, &words)
            .take(60)
            .enumerate()
            .map(|(i, (chosen, _, note))| {
                ui::menu_item(("model", i), chosen.name.clone(), cx)
                    .child(div().flex_1().truncate().child(ui::text(chosen.name.clone())))
                    .child(div().flex_none().text_size(px(13.0)).text_color(c.dim).child(ui::text(note)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.picking = None;
                        let chosen = chosen.clone();
                        edit_settings(cx, |settings| kind.set(settings, Some(chosen)));
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let is_empty = items.is_empty();
        let reset = matches!(kind, Use::Kind(_)).then(|| {
            ui::menu_item("same", "Как для картинок", cx).child(ui::text("Как для картинок")).on_click(
                cx.listener(move |view, _, _, cx| {
                    view.picking = None;
                    edit_settings(cx, |settings| kind.set(settings, None));
                    cx.notify();
                }),
            )
        });
        deferred(
            ui::menu(cx)
                .absolute()
                .top(px(40.0))
                .left_0()
                .right_0()
                .child(
                    div()
                        .border_b_1()
                        .border_color(c.line)
                        .mb(px(4.0))
                        .child(Input::new(filter).aria_label("Найти модель").appearance(false)),
                )
                .child(
                    div()
                        .id("models")
                        .max_h(px(240.0))
                        .overflow_y_scroll()
                        .children(reset)
                        .children(items)
                        .when(is_empty, |list| {
                            let text = if self.known.is_empty() {
                                "Сначала подключите сервис"
                            } else {
                                "Такой модели нет"
                            };
                            list.child(div().p(px(10.0)).text_color(c.dim).child(ui::text(text)))
                        }),
                )
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                    cx.stop_propagation();
                    view.picking = None;
                    cx.notify();
                })),
        )
        .with_priority(1)
        .into_any_element()
    }

    fn search_choice(&self, cx: &mut Context<Self>) -> Div {
        let chosen = hub(cx).settings.search;
        let choice = |search: Search, label: &'static str, cx: &mut Context<Self>| {
            ui::segment(label, label, chosen == search, cx)
                .flex_1()
                .h(px(30.0))
                .on_click(cx.listener(move |view, _, window, cx| view.set_search(search, window, cx)))
        };
        ui::segments(cx)
            .child(choice(Search::Usual, "Обычный", cx))
            .child(choice(Search::Brave, "Brave Search", cx))
            .child(choice(Search::Exa, "Exa", cx))
    }

    fn search_note(&self, cx: &Context<Self>) -> Div {
        let settings = &hub(cx).settings;
        let note = match settings.search {
            Search::Usual if settings.has_usual_search() => {
                "Ключ не нужен. Ищет OpenRouter, платите с того же счёта."
            }
            Search::Usual => "Ваш сервис сам не ищет. Агент прочтёт только страницы, которые вы дадите.",
            Search::Brave => "Свой ключ Brave. Находит и страницы, и картинки.",
            Search::Exa => "Свой ключ Exa. Находит страницы по смыслу.",
        };
        div().text_size(px(13.0)).text_color(colors(cx).dim).child(ui::text(note))
    }

    fn chat_choice(&self, cx: &mut Context<Self>) -> Div {
        let current = hub(cx).settings.acp;
        let choice = |acp: Option<AcpKind>, label: &'static str, cx: &mut Context<Self>| {
            ui::segment(label, label, current == acp, cx).h(px(30.0)).on_click(cx.listener(
                move |_, _, _, cx| {
                    edit_settings(cx, |settings| settings.acp = acp);
                    cx.notify();
                },
            ))
        };
        let segments = ui::segments(cx)
            .child(choice(None, "Модель", cx))
            .child(choice(Some(AcpKind::Claude), "Claude Code", cx))
            .child(choice(Some(AcpKind::Codex), "Codex", cx));
        div().flex().flex_col().gap(px(10.0)).child(div().flex().child(segments)).when(
            current.is_some(),
            |part| {
                part.child(
                    div().text_size(px(13.0)).text_color(colors(cx).dim).child(ui::text(
                        "Отвечает по вашей подписке. Поиск, темы и память — на модели агента.",
                    )),
                )
            },
        )
    }

    fn memory_switch(&self, cx: &mut Context<Self>) -> Div {
        let forgets = hub(cx).settings.forgets;
        let choice = |value: bool, label: &'static str, cx: &mut Context<Self>| {
            ui::segment(label, label, forgets == value, cx).h(px(30.0)).on_click(cx.listener(
                move |_, _, _, cx| {
                    // Не отметилось — память остаётся выключенной: иначе разберётся сказанное без неё.
                    if forgets
                        && !value
                        && let Err(error) = hub(cx).agents.skip_said()
                    {
                        tracing::warn!(error = format!("{error:#}"), "чаты не отметились");
                        return;
                    }
                    edit_settings(cx, |settings| settings.forgets = value);
                    hub(cx).agents.watch().turn(value);
                    cx.notify();
                },
            ))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().child(ui::text("Запоминать из разговоров")))
                    .child(ui::segments(cx).child(choice(false, "Да", cx)).child(choice(true, "Нет", cx))),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(colors(cx).dim)
                    .child(ui::text("Делает платные запросы к модели агента.")),
            )
    }

    fn publishing(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let publishes = hub(cx).settings.publishes;
        let choice = |value: bool, label: &'static str, cx: &mut Context<Self>| {
            ui::segment(label, label, publishes == value, cx).flex_1().h(px(30.0)).on_click(cx.listener(
                move |_, _, _, cx| {
                    edit_settings(cx, |settings| settings.publishes = value);
                    cx.notify();
                },
            ))
        };
        let form = div().flex().flex_col().gap(px(10.0)).child(
            ui::segments(cx).child(choice(false, "Вручную", cx)).child(choice(true, "Через свой сервер", cx)),
        );
        let note = |text: String| div().text_size(px(13.0)).text_color(c.dim).child(ui::text(text));
        if !publishes {
            let left = self.waiting(cx);
            return form
                .child(note("В назначенное время придёт напоминание. Файл и подпись будут готовы.".into()))
                .when(left > 0, |form| {
                    form.child(note(format!(
                        "Уже на сервере: {left}. Они выйдут сами, пока не уберёте из расписания."
                    )))
                });
        }
        form.child(
            line("Сервер").child(
                boxed(Input::new(&self.server).aria_label("Сервер публикации").appearance(false), cx)
                    .flex_1()
                    .pr(px(10.0))
                    .children(
                        matches!(self.server_state, Some(Ok(()))).then(|| ui::icon("check", 18.0, c.ok)),
                    ),
            ),
        )
        .child(line("Ключ").child(
            boxed(Input::new(&self.server_key).aria_label("Ключ сервера").appearance(false), cx).flex_1(),
        ))
        .children(match &self.server_state {
            Some(Err(error)) => Some(div().pl(px(124.0)).text_color(c.bad).child(ui::text(error.clone()))),
            _ => None,
        })
    }

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let settings = hub(cx).settings.clone();
        let c = colors(cx);
        let theme = |theme: Theme, label: &'static str, cx: &mut Context<Self>| {
            ui::segment(label, label, settings.theme == theme, cx).flex_1().h(px(30.0)).on_click(
                cx.listener(move |_, _, _, cx| edit_settings(cx, |settings| settings.theme = theme)),
            )
        };
        let part = |name: &'static str| {
            div()
                .pt(px(24.0))
                .pb(px(10.0))
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.dim)
                .child(ui::text(name))
        };
        div()
            .flex()
            .flex_col()
            .child(part("Сервисы").pt_0())
            .child(self.services(cx))
            .child(part("Кто отвечает в чате"))
            .child(self.chat_choice(cx))
            .child(part("Модели"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(self.model_row(Use::Agent, "Агент", cx))
                    .child(self.model_row(Use::Images, "Картинки", cx))
                    .child(self.model_row(Use::Video, "Видео", cx))
                    .child(self.model_row(Use::Music, "Музыка", cx))
                    .child(self.model_row(Use::Voice, "Голос", cx)),
            )
            .child(part("Модели для разных картинок"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .children(IMAGE_KINDS.map(|(kind, label)| self.model_row(Use::Kind(kind), label, cx))),
            )
            .child(part("Поиск"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(line("Сервис").child(self.search_choice(cx).flex_1()))
                    .child(if settings.search == Search::Usual {
                        div().pl(px(124.0)).child(self.search_note(cx))
                    } else {
                        line("Ключ").child(
                            boxed(
                                Input::new(&self.search_key).aria_label("Ключ поиска").appearance(false),
                                cx,
                            )
                            .flex_1(),
                        )
                    }),
            )
            .child(part("Публикация"))
            // «Ключ» есть и в «Поиске»: без своего id обе подписи делили бы одно выделение.
            .child(div().id("publishing").child(self.publishing(cx)))
            .child(part("Память"))
            .child(self.memory_switch(cx))
            .child(part("Тема"))
            .child(
                ui::segments(cx)
                    .child(theme(Theme::System, "Как в системе", cx))
                    .child(theme(Theme::Light, "Светлая", cx))
                    .child(theme(Theme::Dark, "Тёмная", cx)),
            )
    }
}

fn line(label: &'static str) -> Div {
    div().flex().items_center().child(div().w(px(124.0)).flex_none().child(ui::text(label)))
}

fn boxed(input: Input, cx: &App) -> Div {
    div()
        .h(px(36.0))
        .flex()
        .items_center()
        .rounded(px(8.0))
        .border_1()
        .border_color(colors(cx).border)
        .child(input)
}

fn has_key(name: &str) -> bool {
    matches!(keys::read(name), Ok(Some(_)))
}

fn service_name(url: &str) -> String {
    if url.contains("openrouter.ai") {
        return "OpenRouter".into();
    }
    let host = url.split("://").last().unwrap_or_default().split(['/', ':']).next().unwrap_or_default();
    host.to_owned()
}

/// Первое подключение OpenRouter не должно упираться в список из сотен моделей.
fn suggest(settings: &mut Settings, service: &Service, models: &[ModelInfo]) {
    for (kind, id) in [
        (Use::Agent, "google/gemini-helium"),
        (Use::Images, "google/gemini-nano-banana-3"),
        (Use::Video, "google/gemini-omni-1.2-flash"),
        (Use::Music, "google/lyria-4"),
        (Use::Voice, "elevenlabs/scribe-v3"),
    ] {
        if kind.of(settings).is_none()
            && let Some(model) = models.iter().find(|model| model.id == id)
        {
            let model =
                Model { service: service.url.clone(), id: model.id.clone(), name: model.name.clone() };
            kind.set(settings, Some(model));
        }
    }
}

/// В новой версии могла появиться модель по умолчанию там, где раньше человеку предлагали выбрать самому.
pub fn fill_models(cx: &mut App) {
    let settings = &hub(cx).settings;
    let is_full = [Use::Agent, Use::Images, Use::Video, Use::Music, Use::Voice]
        .iter()
        .all(|kind| kind.of(settings).is_some());
    let service = settings.services.iter().find(|service| service.url == openrouter()).cloned();
    let Some(service) = service.filter(|_| !is_full) else { return };
    let url = service.url.clone();
    let asked = RUNTIME.spawn(async move {
        let key = keys::read(&url).ok()??;
        llm::models(&url, &key).await.ok()
    });
    cx.spawn(async move |cx| {
        if let Ok(Some(models)) = asked.await {
            cx.update(|cx| {
                if hub(cx).settings.services.contains(&service) {
                    edit_settings(cx, |settings| suggest(settings, &service, &models));
                }
            });
        }
    })
    .detach();
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(step) = self.step {
            return self.welcome_page(step, cx);
        }
        let c = colors(cx);
        let tab = |page: Page, label: &'static str, cx: &mut Context<Self>| {
            ui::segment(label, label, self.page == page, cx).on_click(cx.listener(move |view, _, _, cx| {
                view.page = page;
                view.memory_hold = None;
                if page == Page::Spend {
                    view.refresh_spend(cx);
                }
                cx.notify();
            }))
        };
        let tabs = ui::segments(cx)
            .occlude()
            .child(tab(Page::Form, "Настройки", cx))
            .child(tab(Page::Memory, "Общая память", cx))
            .child(tab(Page::Spend, "Расходы", cx));
        let body: AnyElement = if self.page == Page::Spend {
            div()
                .id("spend")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(28.0))
                .child(self.spend_page(cx))
                .into_any_element()
        } else if self.page == Page::Memory {
            div()
                .flex_1()
                .min_h_0()
                .p(px(28.0))
                .child(
                    Textarea::new(&self.memory)
                        .aria_label("Общая память")
                        .appearance(false)
                        .h_full()
                        .text_size(px(15.0))
                        .line_height(px(25.0)),
                )
                .into_any_element()
        } else {
            div()
                .id("settings")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(28.0))
                .child(self.form(cx))
                .into_any_element()
        };
        div()
            .track_focus(&self.focus)
            .capture_action(ui::copy_selected)
            .on_action(cx.listener(Self::close_models))
            .on_action(cx.listener(|view, _: &CloseSettings, window, cx| {
                view.save_search_key(window, cx);
                window.remove_window();
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(c.paper)
            .text_color(c.ink)
            .text_size(px(14.0))
            .line_height(px(20.0))
            .font_family(SharedString::from(theme::FONT))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(TitleBar::new().h(px(48.0)).bg(c.bar).border_color(c.line))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(48.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(tabs),
                    ),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().px(px(28.0)).pt(px(14.0)).text_color(c.bad).child(ui::text(error))),
            )
            .child(body)
            .child(ui::selection_guard(&self.focus))
            .into_any_element()
    }
}
