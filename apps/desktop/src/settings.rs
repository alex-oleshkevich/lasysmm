use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, FocusHandle, FontWeight, Pixels, SharedString,
    Subscription, Task, WeakEntity, Window, WindowBounds, WindowDecorations, WindowHandle, WindowOptions,
    deferred, div, prelude::*, px, relative, size,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::{Root, TitleBar};
use lasysmm_core::acp::AgentState;
use lasysmm_core::llm::{self, LlmError, ModelInfo};
use lasysmm_core::memory::{Field, Hold};
use lasysmm_core::model::Status;
use lasysmm_core::release::{NOT_KNOWN, Server, key_name, on_server, waits_on_server};
use lasysmm_core::settings::{
    AcpKind, ImageKind, Model, Search, Service, Settings, Theme, cloud, openrouter, service_url,
};
use lasysmm_core::{RUNTIME, keys};

use crate::app::{CloseSettings, Escape, titlebar};
use crate::hub::{edit_settings, hub};
use crate::providers::{self, Layout, Pick, Providers, chat_rows};
use crate::sidebar;
use crate::theme::{self, colors};
use crate::ui;

mod spend;
mod welcome;

pub use welcome::Welcomed;

const NO_KEY: &str = "Ключа нет в хранилище паролей";
const BAD_KEY: &str = "В ключе лишние знаки. Скопируйте его ещё раз";
const NO_SERVER_KEY: &str = "Впишите ключ сервера";
/// Так отвечает `apps/server`.
const WRONG_SERVER_KEY: &str = "Ключ сервера не подошёл";

struct Opened(WindowHandle<Root>);

struct Shown(WeakEntity<SettingsView>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Models,
    Connections,
    Publishing,
    Memory,
    Spend,
}

const PAGES: [(Page, &str); 5] = [
    (Page::Models, "Модели"),
    (Page::Connections, "Подключения"),
    (Page::Publishing, "Публикация"),
    (Page::Memory, "Память"),
    (Page::Spend, "Расходы"),
];

impl gpui::Global for Opened {}

impl gpui::Global for Shown {}

/// Без раздела открытое окно остаётся на своём.
pub fn open(page: Option<Page>, cx: &mut App) {
    let settings = &hub(cx).settings;
    // Без сервисов модель выбрать не из чего.
    let has_choice = !settings.services.is_empty() || settings.acp.is_some();
    let page = page.map(|page| if page == Page::Models && !has_choice { Page::Connections } else { page });
    if let Some(opened) = cx.try_global::<Opened>() {
        let opened = opened.0;
        if opened.update(cx, |_, window, _| window.activate_window()).is_ok() {
            if let (Some(page), Some(view)) = (page, cx.global::<Shown>().0.upgrade()) {
                view.update(cx, |view, cx| view.turn_to(page, cx));
            }
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(760.0), px(620.0)), cx);
    let options = WindowOptions {
        titlebar: Some(titlebar(48.0)),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(640.0), px(480.0))),
        app_id: Some("lasysmm".into()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    let opening = cx.open_window(options, move |window, cx| {
        window.set_window_title("Настройки");
        let view = cx.new(|cx| {
            let mut view = SettingsView::new(window, cx);
            if let Some(page) = page {
                view.turn_to(page, cx);
            }
            // Не в `new`: им же строится первый запуск, где агентов не видно.
            if view.page == Page::Connections {
                providers::ask(cx);
            }
            view
        });
        cx.set_global(Shown(view.downgrade()));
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
    /// Меняют ключ этого сервиса. Пусто — подключают новый.
    changed: Option<String>,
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
    let key = keys::read(&url).map_err(|error| error.to_string())?.ok_or_else(|| NO_KEY.to_owned())?;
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Hand,
    /// Общий сервер: ни адреса, ни ключа человек не вводит.
    Cloud,
    Own,
}

impl Way {
    fn of(settings: &Settings) -> Self {
        match settings.publishes {
            false => Self::Hand,
            true if settings.server.is_some() && settings.server == cloud() => Self::Cloud,
            true => Self::Own,
        }
    }
}

/// Живой прежний сервер выпустит свои посты сам, на новом они вышли бы второй раз.
async fn leave_old(old: Option<String>, waiting: usize) -> anyhow::Result<()> {
    if old.is_some() && old == cloud() {
        // Общий сервер молчит недолго и потом всё выпустит. Посты пропали, только если он стёр ключ.
        let answer = match Server::of(old.as_deref()) {
            Ok(server) => server.accounts().await.map(|_| ()),
            Err(error) => Err(error),
        };
        return match answer {
            Err(error) if error.to_string() == NOT_KNOWN => Ok(()),
            _ => Err(anyhow::anyhow!(still_waits(waiting))),
        };
    }
    if let Some(old) = old.and_then(|old| Server::of(Some(&old)).ok())
        && old.accounts().await.is_ok()
    {
        anyhow::bail!(still_waits(waiting));
    }
    Ok(())
}

fn still_waits(n: usize) -> String {
    format!("На прежнем сервере ждут посты: {n}. Уберите их из расписания или ответьте, вышли ли они")
}

struct Picking {
    kind: Use,
    /// Открыта строка «Чат»: в списке провайдеры, а не только модели сервисов.
    is_chat: bool,
    filter: Entity<InputState>,
    /// Снизу строки списку мало места: он встаёт над ней.
    is_up: bool,
    height: Pixels,
    _listen: Subscription,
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
    /// Опросы сервисов по адресу. Убранный опрос уже ничего не изменит.
    learning: BTreeMap<String, Task<()>>,
    /// Сервис, про который спросили «Убрать?»: вместе с ним стирается ключ.
    removing: Option<String>,
    /// Сервис, у которого открыто меню «⋯».
    service_menu: Option<String>,
    has_theme_menu: bool,
    /// Адрес сервиса, у которого в строке «Чат» показаны все модели.
    all: Option<String>,
    /// Что стоит в открытом списке строки «Чат».
    layout: Rc<RefCell<Layout>>,
    has_kinds: bool,
    picking: Option<Picking>,
    search_key: Entity<InputState>,
    search_saved: bool,
    has_search_form: bool,
    server: Entity<InputState>,
    server_key: Entity<InputState>,
    server_state: Option<Result<(), String>>,
    /// Идущая проверка. Убранная ничего не сохранит.
    server_check: Option<Task<()>>,
    has_server_form: bool,
    /// Выбран свой сервер. Посты пойдут через него, только когда он ответит.
    wants: Way,
    /// Спросили «Отключить?».
    is_leaving: bool,
    /// «Отключить» не вышло: «Повторить» повторяет его, а не подключение.
    has_stayed: bool,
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
        let address = settings.server.clone().filter(|url| Some(url) != cloud().as_ref()).unwrap_or_default();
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
            TextareaState::new(window, cx).placeholder("Например: без смайлов").default_value(shared)
        });
        let listen = vec![
            cx.subscribe_in(&search_key, window, |view, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } if view.step.is_some() => view.finish(window, cx),
                InputEvent::PressEnter { .. } | InputEvent::Blur => view.save_search_key(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&server, window, |view, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.save_server(window, cx);
                }
            }),
            cx.subscribe_in(&server_key, window, |view, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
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
            cx.observe_global::<Providers>(|_, cx| cx.notify()),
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
            page: Page::Models,
            spend: spend::View::now(),
            adding: None,
            known: Vec::new(),
            learning: BTreeMap::new(),
            removing: None,
            service_menu: None,
            all: None,
            layout: Rc::default(),
            has_theme_menu: false,
            has_kinds: false,
            picking: None,
            search_key,
            search_saved: false,
            has_search_form: false,
            server,
            server_key,
            server_state: None,
            server_check: None,
            has_server_form: false,
            wants: Way::of(&settings),
            is_leaving: false,
            has_stayed: false,
            memory,
            memory_hold: None,
            error: None,
            focus: cx.focus_handle(),
            _listen: listen,
        };
        view.search_saved = settings.search.key_name().is_some_and(has_key);
        view.refresh_search_hint(window, cx);
        match view.wants {
            Way::Hand => {}
            Way::Cloud => view.join_cloud(window, cx),
            Way::Own => view.save_server(window, cx),
        }
        if settings.services.is_empty() {
            view.page = Page::Connections;
            view.start_adding(window, cx);
        }
        for service in settings.services {
            view.learn(service, cx);
        }
        view
    }

    fn turn_to(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.forget_bad_key();
        self.memory_hold = None;
        if page == Page::Spend {
            self.refresh_spend(cx);
        }
        if page == Page::Connections {
            providers::ask(cx);
        }
        cx.notify();
    }

    fn reread_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shared = hub(cx).store.shared();
        if self.memory.read(cx).value() != shared {
            self.memory.update(cx, |input, cx| input.set_value(shared, window, cx));
        }
    }

    fn learn(&mut self, service: Service, cx: &mut Context<Self>) {
        let asked = RUNTIME.spawn(ask_models(service.url.clone()));
        let url = service.url.clone();
        let task = cx.spawn(async move |view, cx| {
            let models = asked.await.unwrap_or_else(|_| Err("Проверка прервалась".into()));
            let _ = view.update(cx, |view: &mut Self, cx| {
                view.known.retain(|known| known.service.url != service.url);
                view.known.push(Known { service, models });
                cx.notify();
            });
        });
        self.learning.insert(url, task);
    }

    fn start_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_form(None, window, cx);
    }

    fn start_form(&mut self, changed: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        // Идёт проверка другого ключа: её ответ попал бы в новую форму.
        if self.adding.as_ref().is_some_and(|adding| adding.is_checking) {
            return;
        }
        let is_first = hub(cx).settings.services.iter().all(|service| service.url != openrouter());
        let address = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("Адрес, например openrouter.ai/api/v1");
            if let Some(url) = &changed {
                input.default_value(url.clone())
            } else if is_first {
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
        if is_first || changed.is_some() { &key } else { &address }
            .update(cx, |input, cx| input.focus(window, cx));
        self.adding =
            Some(Adding { changed, address, key, is_checking: false, error: None, _listen: listen });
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
            (Ok(_), false) if adding.key.read(cx).value().trim().is_empty() => Err("Впишите ключ".into()),
            (Ok(_), false) => Err(BAD_KEY.into()),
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
            if !settings.services.contains(&service) {
                settings.services.retain(|other| other.url != service.url);
                settings.services.push(service.clone());
            }
            if service.url == openrouter() {
                suggest(settings, &service, &models);
            }
        });
        self.learning.remove(&service.url);
        self.known.retain(|known| known.service.url != service.url);
        self.known.push(Known { service, models: Ok(models) });
        self.step_after_service(cx);
    }

    fn remove_service(&mut self, url: String, cx: &mut Context<Self>) {
        self.removing = None;
        self.learning.remove(&url);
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

    fn forget_bad_key(&mut self) {
        self.error.take_if(|error| error == BAD_KEY);
    }

    fn save_search_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.search_key.read(cx).value();
        if typed.trim().is_empty() {
            self.forget_bad_key();
            cx.notify();
            return;
        }
        let Some(name) = hub(cx).settings.search.key_name() else { return };
        let Some(key) = keys::clean(&typed) else {
            self.error = Some(BAD_KEY.into());
            cx.notify();
            return;
        };
        match keys::save(name, &key) {
            Ok(()) => {
                self.search_saved = true;
                self.has_search_form = false;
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
        if self.server_check.is_some() {
            return;
        }
        let address = self.server.read(cx).value().trim().to_owned();
        let typed = self.server_key.read(cx).value().trim().to_owned();
        cx.notify();
        if address.is_empty() {
            self.server_state = Some(Err("Впишите адрес сервера".into()));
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
        let key = match keys::clean(&typed) {
            None if !typed.is_empty() => Err(BAD_KEY),
            Some(key) => Ok(key),
            None => keys::read(&name).ok().flatten().ok_or(NO_SERVER_KEY),
        };
        let key = match key {
            Ok(key) => key,
            Err(error) => {
                self.server_state = Some(Err(error.into()));
                return;
            }
        };
        self.server_state = None;
        let server = Server::new(&url, &key);
        let waiting = self.waiting(cx);
        let old = hub(cx).settings.server.clone().filter(|old| *old != url && waiting > 0);
        let asked = RUNTIME.spawn(async move {
            leave_old(old, waiting).await?;
            server.accounts().await
        });
        self.server_check = Some(cx.spawn_in(window, async move |view, cx| {
            let checked = asked.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Проверка прервалась")));
            let _ = view.update_in(cx, |view, window, cx| {
                view.server_check = None;
                cx.notify();
                // Поля поправили, пока сервер отвечал: ответ уже не про них.
                if view.server.read(cx).value().trim() != address
                    || view.server_key.read(cx).value().trim() != typed
                {
                    return;
                }
                let is_moved = hub(cx).settings.server.as_ref().is_some_and(|old| *old != url);
                let now = view.waiting(cx);
                let saved = checked.and_then(|_| {
                    // Пока новый отвечал, на прежний ушёл ещё один пост.
                    anyhow::ensure!(!is_moved || now <= waiting, still_waits(now));
                    if typed.is_empty() { Ok(()) } else { keys::save(&name, &key) }
                });
                if saved.is_ok() {
                    view.server_key.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                        input.set_placeholder("••••••••••••••••", window, cx);
                    });
                    view.server.update(cx, |input, cx| input.set_value(url.clone(), window, cx));
                    view.has_server_form = false;
                    edit_settings(cx, |settings| {
                        settings.server = Some(url);
                        settings.publishes = true;
                    });
                }
                view.server_state = Some(saved.map_err(|error| error.to_string()));
            });
        }));
    }

    fn remove_server(&mut self, cx: &mut Context<Self>) {
        let waiting = self.waiting(cx);
        if waiting > 0 {
            self.server_state = Some(Err(still_waits(waiting)));
        } else {
            self.server_state = None;
            self.has_server_form = false;
            self.wants = Way::Hand;
            edit_settings(cx, |settings| {
                settings.server = None;
                settings.publishes = false;
            });
        }
        cx.notify();
    }

    fn set_publishing(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        if self.wants == way {
            return;
        }
        self.wants = way;
        self.is_leaving = false;
        if way == Way::Hand {
            edit_settings(cx, |settings| settings.publishes = false);
        }
        self.reset_server_form(window, cx);
        match way {
            Way::Hand => {}
            Way::Cloud => self.join_cloud(window, cx),
            Way::Own if self.server.read(cx).value().is_empty() => {}
            Way::Own => self.save_server(window, cx),
        }
    }

    fn join_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = cloud().filter(|_| self.server_check.is_none()) else { return };
        self.server_state = None;
        self.has_stayed = false;
        cx.notify();
        let waiting = self.waiting(cx);
        let old = hub(cx).settings.server.clone();
        let is_moved = old.as_ref().is_some_and(|old| *old != url);
        let address = url.clone();
        let asked = RUNTIME.spawn(async move {
            leave_old(old.filter(|_| is_moved && waiting > 0), waiting).await?;
            Server::join(&address, if is_moved { 0 } else { waiting }).await
        });
        self.server_check = Some(cx.spawn_in(window, async move |view, cx| {
            let joined = asked.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Проверка прервалась")));
            let _ = view.update(cx, |view, cx| {
                view.server_check = None;
                let now = view.waiting(cx);
                // Пока новый отвечал, на прежний ушёл ещё один пост.
                let joined = joined.and_then(|()| {
                    anyhow::ensure!(!is_moved || now <= waiting, still_waits(now));
                    Ok(())
                });
                if joined.is_ok() {
                    edit_settings(cx, |settings| {
                        settings.server = Some(url);
                        settings.publishes = true;
                    });
                }
                view.server_state = Some(joined.map_err(|error| error.to_string()));
                cx.notify();
            });
        }));
    }

    /// «Отключить»: сервер забывает аккаунты, посты и файлы, а здесь снова публикация вручную.
    fn leave_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_leaving = false;
        if self.server_check.is_some() {
            return;
        }
        self.has_stayed = true;
        let waiting = self.waiting(cx);
        if waiting > 0 {
            self.server_state = Some(Err(format!(
                "На сервере ждут посты: {waiting}. Уберите их из расписания или ответьте, вышли ли они"
            )));
            cx.notify();
            return;
        }
        let server = Server::of(hub(cx).settings.server.as_deref());
        let asked = RUNTIME.spawn(async move { server?.leave().await });
        self.server_check = Some(cx.spawn_in(window, async move |view, cx| {
            let left = asked.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Не вышло отключить")));
            let _ = view.update(cx, |view, cx| {
                view.server_check = None;
                view.server_state = left.as_ref().err().map(|error| Err(error.to_string()));
                if left.is_ok() {
                    view.wants = Way::Hand;
                    edit_settings(cx, |settings| {
                        settings.server = None;
                        settings.publishes = false;
                    });
                    let store = hub(cx).store.clone();
                    // Невышедшие посты сервер стёр: повторить их там уже нельзя.
                    for chat in store.chats().unwrap_or_default() {
                        if on_server(&chat) && chat.status != Status::Published {
                            let _ = hub(cx).releases.forget(chat.id);
                        }
                    }
                    for client in store.clients().unwrap_or_default() {
                        if client.account.is_some() {
                            let _ = store.edit_client(client.id, |client| client.account = None);
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Недописанный адрес уходит, снова виден тот сервер, что работает.
    fn forget_server_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_server_form(window, cx);
        self.save_server(window, cx);
    }

    fn reset_server_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.server_check = None;
        self.server_state = None;
        self.has_stayed = false;
        self.has_server_form = false;
        let address = hub(cx).settings.server.clone().filter(|url| Some(url) != cloud().as_ref());
        let address = address.unwrap_or_default();
        self.server.update(cx, |input, cx| input.set_value(address, window, cx));
        self.server_key.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn change_server(&mut self, cx: &mut Context<Self>) {
        self.server_check = None;
        self.server_state = None;
        self.has_server_form = true;
        cx.notify();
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
        self.error = None;
        // Вписанный ключ относится к прежнему поиску.
        self.save_search_key(window, cx);
        self.search_key.update(cx, |input, cx| input.set_value("", window, cx));
        self.forget_bad_key();
        edit_settings(cx, |settings| settings.search = search);
        self.has_search_form = false;
        self.search_saved = search.key_name().is_some_and(has_key);
        self.refresh_search_hint(window, cx);
        cx.notify();
    }

    /// Один список: агенты на этом компьютере, за ними сервисы моделей.
    fn providers(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let services = hub(cx).settings.services.clone();
        let is_only = services.is_empty();
        let rows: Vec<Div> = services
            .into_iter()
            .enumerate()
            .map(|(i, service)| {
                let is_changed =
                    self.adding.as_ref().is_some_and(|adding| adding.changed.as_ref() == Some(&service.url));
                let row = if self.removing.as_ref() == Some(&service.url) {
                    self.service_removal(service, cx)
                } else if is_changed {
                    self.service_form(false, cx)
                } else {
                    self.service_row(i, service, cx)
                };
                div().border_b_1().border_color(c.line).child(row)
            })
            .collect();
        let last = if self.adding.as_ref().is_some_and(|adding| adding.changed.is_none()) {
            self.service_form(is_only, cx).into_any_element()
        } else {
            row()
                .id("add-service")
                .cursor_pointer()
                .rounded_b(px(10.0))
                .hover(|style| style.bg(c.stage))
                .font_weight(FontWeight::MEDIUM)
                .child(ui::text("Добавить провайдера…"))
                .on_click(cx.listener(|view, _, window, cx| view.start_adding(window, cx)))
                .into_any_element()
        };
        card(cx).children(self.agents(cx)).children(rows).child(last)
    }

    fn service_row(&self, i: usize, service: Service, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let url = service.url.clone();
        let known = self.known.iter().find(|known| known.service.url == url).map(|known| &known.models);
        let title = div().truncate().font_weight(FontWeight::MEDIUM).child(ui::text(service.name.clone()));
        let named = |note: Div| div().flex_1().min_w_0().child(title).child(note);
        let line = row().py(px(8.0));
        let line = if let Some(Err(error)) = known {
            let needs_key = *error == LlmError::Key.to_string() || error == NO_KEY;
            let label = if needs_key { "Сменить ключ" } else { "Повторить" };
            line.child(named(hint(error.clone(), cx).text_color(c.bad))).child(
                ui::outlined(("service-fix", i), label, cx).h(px(30.0)).on_click(cx.listener(
                    move |view, _, window, cx| {
                        if needs_key {
                            view.start_form(Some(service.url.clone()), window, cx);
                        } else {
                            view.known.retain(|known| known.service.url != service.url);
                            view.learn(service.clone(), cx);
                            cx.notify();
                        }
                    },
                )),
            )
        } else {
            let address = url.split("://").last().unwrap_or_default().to_owned();
            let note = match known {
                Some(_) => format!("Ключ вписан · {address}"),
                None => address,
            };
            line.child(named(hint(note, cx).truncate())).child(match known {
                None => ui::spinner(16.0, cx),
                Some(_) => ui::icon("check", 18.0, c.ok),
            })
        };
        let menu = (self.service_menu.as_ref() == Some(&url)).then(|| {
            let (changed, removed) = (url.clone(), url.clone());
            let list = ui::menu(cx)
                .id("service-menu")
                .absolute()
                .top(px(32.0))
                .right_0()
                .min_w(px(170.0))
                .child(
                    ui::menu_item("change-key", "Сменить ключ", cx).child(ui::text("Сменить ключ")).on_click(
                        cx.listener(move |view, _, window, cx| {
                            view.service_menu = None;
                            view.start_form(Some(changed.clone()), window, cx);
                        }),
                    ),
                )
                .child(
                    ui::menu_item("remove-service", "Убрать", cx)
                        .text_color(c.bad)
                        .child(ui::text("Убрать"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.service_menu = None;
                            view.removing = Some(removed.clone());
                            cx.notify();
                        })),
                )
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                    cx.stop_propagation();
                    view.service_menu = None;
                    cx.notify();
                }));
            deferred(list).with_priority(1)
        });
        let more = ui::icon_button(("service-more", i), "dots", "Действия", cx).on_click(cx.listener(
            move |view, _, _, cx| {
                let is_open = view.service_menu.as_ref() == Some(&url);
                view.service_menu = (!is_open).then(|| url.clone());
                cx.notify();
            },
        ));
        line.child(div().relative().flex_none().child(more).children(menu))
    }

    fn service_removal(&self, service: Service, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let settings = &hub(cx).settings;
        let uses = |kind: Use| kind.of(settings).is_some_and(|model| model.service == service.url);
        let has_agent = settings.acp.is_some();
        let name = |kind: Use, name| {
            if has_agent && kind == Use::Agent { "Фоновые задачи" } else { name }
        };
        let mut lost: Vec<&str> =
            MODELS.iter().filter(|(kind, _)| uses(*kind)).map(|(kind, label)| name(*kind, *label)).collect();
        lost.extend(IMAGE_KINDS.iter().filter(|(kind, _)| uses(Use::Kind(*kind))).map(|(_, name)| *name));
        let note = if lost.is_empty() {
            "Ключ сотрётся.".to_owned()
        } else {
            format!("Ключ сотрётся. Выбор модели пропадёт: {}.", lost.join(", "))
        };
        row()
            .py(px(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::text(format!("Убрать «{}»?", service.name))),
                    )
                    .child(div().text_size(px(13.0)).text_color(c.dim).child(ui::text(note))),
            )
            .child(ui::quiet("remove-no", "Оставить", cx).on_click(cx.listener(|view, _, _, cx| {
                view.removing = None;
                cx.notify();
            })))
            .child(
                ui::quiet("remove-yes", "Убрать", cx).text_color(c.bad).on_click(
                    cx.listener(move |view, _, _, cx| view.remove_service(service.url.clone(), cx)),
                ),
            )
    }

    /// Единственную форму не закрыть: без сервиса приложение не работает.
    fn service_form(&self, is_only: bool, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let Some(adding) = &self.adding else { return div() };
        let is_new = adding.changed.is_none();
        let label = match (adding.is_checking, is_new) {
            (true, _) => "Проверяю…",
            (_, true) => "Подключить",
            _ => "Сохранить",
        };
        let name = adding.changed.as_ref().map(|url| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(ui::text(format!("Новый ключ: {}", service_name(url))))
        });
        div()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .children(name)
            .when(is_new, |form| {
                form.child(boxed(Input::new(&adding.address).aria_label("Адрес").appearance(false), cx))
            })
            .child(boxed(Input::new(&adding.key).aria_label("Ключ").appearance(false), cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        ui::primary("connect", label, cx)
                            .on_click(cx.listener(|view, _, _, cx| view.add_service(cx))),
                    )
                    .when(!is_only && !adding.is_checking, |buttons| {
                        buttons.child(ui::quiet("connect-no", "Отмена", cx).on_click(cx.listener(
                            |view, _, _, cx| {
                                view.adding = None;
                                cx.notify();
                            },
                        )))
                    }),
            )
            .children(adding.error.clone().map(|error| div().text_color(c.bad).child(ui::text(error))))
    }

    /// Модель, цена и стрелка: одинаковы в настройках и при первом запуске.
    fn model_face(&self, kind: Use, cx: &mut Context<Self>) -> [Div; 3] {
        let c = colors(cx);
        let settings = &hub(cx).settings;
        let chosen = kind.of(settings);
        let note = chosen.and_then(|model| {
            let service = settings.services.iter().find(|service| service.url == model.service)?;
            let known = self.known.iter().find(|known| known.service.url == model.service);
            let found =
                known.and_then(|known| known.models.iter().flatten().find(|info| info.id == model.id));
            Some(model_note(settings.services.len(), service, found.and_then(|info| info.price.as_deref())))
        });
        let name = match chosen {
            Some(model) => {
                div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(ui::text(model.name.clone()))
            }
            None => div().text_color(c.dim).child(ui::text(match kind {
                Use::Kind(_) => "Как для картинок",
                _ => "Не выбрана",
            })),
        };
        let price = div().text_size(px(13.0)).text_color(c.dim).children(note.map(ui::text));
        // В узком окне первой уступает место цена, а не название.
        [
            name,
            price.flex_grow(1.0).flex_shrink(1000.0).min_w_0().truncate(),
            div().flex_none().child(ui::icon("chevron-down", 16.0, c.ink)),
        ]
    }

    fn model_row(&self, kind: Use, label: &'static str, cx: &mut Context<Self>) -> Div {
        let face = self.model_face(kind, cx);
        line(label).child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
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
                        .border_color(colors(cx).border)
                        .cursor_pointer()
                        .children(face)
                        .on_click(
                            cx.listener(move |view, event, window, cx| view.pick(kind, event, window, cx)),
                        ),
                )
                .children(self.model_list(kind, false, cx)),
        )
    }

    fn model_item(&self, kind: Use, label: &'static str, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let is_kind = matches!(kind, Use::Kind(_));
        let (left, width, height) = if is_kind { (28.0, 104.0, 38.0) } else { (14.0, 118.0, 44.0) };
        let [name, price, chevron] = self.model_face(kind, cx);
        div()
            .relative()
            .border_b_1()
            .border_color(c.line)
            .child(
                div()
                    .id(label)
                    .min_h(px(height))
                    .pl(px(left))
                    .pr(px(14.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .rounded(px(9.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(c.stage))
                    .child(div().w(px(width)).flex_none().child(ui::text(label)))
                    // Не хватило ширины: цена встаёт под название.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .py(px(3.0))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(7.0))
                            .child(name.max_w_full())
                            .child(price),
                    )
                    .child(chevron)
                    .on_click(cx.listener(move |view, event, window, cx| view.pick(kind, event, window, cx))),
            )
            .children(self.model_list(kind, false, cx))
    }

    fn kinds(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let settings = &hub(cx).settings;
        let own: Vec<String> = IMAGE_KINDS
            .iter()
            .filter_map(|(kind, name)| {
                settings.images_by.get(kind).map(|model| format!("{name}: {}", model.name))
            })
            .collect();
        let note =
            if own.is_empty() { "Везде одна модель".to_owned() } else { own.join(", ") };
        let chevron = if self.has_kinds { "chevron-up" } else { "chevron-down" };
        div()
            .child(
                div().border_b_1().border_color(c.line).child(
                    div()
                        .id("kinds")
                        .h(px(38.0))
                        .pl(px(28.0))
                        .pr(px(14.0))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .rounded(px(9.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(c.stage))
                        .child(div().flex_none().child(ui::text("Для разных видов")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.0))
                                .text_color(c.dim)
                                .child(ui::text(note)),
                        )
                        .child(ui::icon(chevron, 16.0, c.ink))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.has_kinds = !view.has_kinds;
                            cx.notify();
                        })),
                ),
            )
            .when(self.has_kinds, |part| {
                part.children(IMAGE_KINDS.map(|(kind, name)| self.model_item(Use::Kind(kind), name, cx)))
            })
    }

    fn pick_chat(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.all = None;
        self.pick(Use::Agent, event, window, cx);
        // Первый запуск выбирает только модель сервиса.
        if let Some(picking) = self.picking.as_mut().filter(|_| self.step.is_none()) {
            picking.is_chat = true;
            picking
                .filter
                .update(cx, |input, cx| input.set_placeholder("Найти модель или провайдера", window, cx));
            providers::ask(cx);
        }
    }

    fn pick(&mut self, kind: Use, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        *self.layout.borrow_mut() = Layout::default();
        if self.picking.take().is_some_and(|picking| picking.kind == kind) {
            return;
        }
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Найти модель"));
        filter.update(cx, |input, cx| input.focus(window, cx));
        let listen = cx.subscribe(&filter, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let (at, bottom) = (event.position().y, window.viewport_size().height);
        let is_up = at > bottom / 2.0;
        // Шапка окна, сама строка и поле поиска над списком.
        let room = if is_up { at - px(48.0) } else { bottom - at } - px(108.0);
        let height = room.clamp(px(72.0), px(240.0));
        self.picking = Some(Picking { kind, is_chat: false, filter, is_up, height, _listen: listen });
    }

    fn close_models(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        self.picking = None;
        self.service_menu = None;
        self.has_theme_menu = false;
        self.removing = None;
        cx.notify();
    }

    fn model_list(&self, kind: Use, is_chat: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Picking { filter, is_up, height, .. } =
            self.picking.as_ref().filter(|picking| (picking.kind, picking.is_chat) == (kind, is_chat))?;
        let c = colors(cx);
        let words = filter.read(cx).value().to_lowercase();
        let settings = &hub(cx).settings;
        let chosen = kind.of(settings);
        let is_chosen = |model: &Model| {
            chosen.is_some_and(|chosen| (&chosen.service, &chosen.id) == (&model.service, &model.id))
        };
        let mut models: Vec<(Model, String, bool)> =
            found(&self.known, settings.services.len(), kind, &words)
                .map(|(model, _, note)| {
                    let is_on = is_chosen(&model);
                    (model, note, is_on)
                })
                .collect();
        // Моделей сотни: выбранная иначе не попала бы в показанные.
        models.sort_by_key(|(.., is_on)| !is_on);
        let is_common = chosen.is_none();
        let empty = if settings.services.is_empty() {
            "Сначала подключите сервис".to_owned()
        } else if self.known.len() < settings.services.len() {
            "Загружаю модели".to_owned()
        } else {
            let trouble = self.known.iter().find_map(|known| known.models.as_ref().err());
            trouble.cloned().unwrap_or_else(|| "Такой модели нет".to_owned())
        };
        let tick = move |is_on: bool| {
            div().w(px(16.0)).flex_none().children(is_on.then(|| ui::icon("check", 16.0, c.ink)))
        };
        let mut items: Vec<AnyElement> = models
            .into_iter()
            .take(60)
            .enumerate()
            .map(|(i, (model, note, is_on))| {
                ui::menu_item(("model", i), model.name.clone(), cx)
                    .when(is_on, |item| item.font_weight(FontWeight::SEMIBOLD))
                    .child(div().flex_1().min_w_0().truncate().child(ui::text(model.name.clone())))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(c.dim)
                            .child(ui::text(note)),
                    )
                    .child(tick(is_on))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.picking = None;
                        let model = model.clone();
                        edit_settings(cx, |settings| kind.set(settings, Some(model)));
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        if is_chat {
            let pick = |view: &mut Self, pick: Pick, _: &mut Window, cx: &mut Context<Self>| {
                match pick {
                    Pick::All(url) => view.all = Some(url),
                    Pick::SignIn(kind) => providers::sign_in(kind, cx),
                    Pick::CancelSignIn(kind) => providers::cancel_sign_in(kind, cx),
                    pick => {
                        view.picking = None;
                        providers::choose(pick, cx);
                    }
                }
                cx.notify();
            };
            items = chat_rows(&self.known, &[], &words, self.all.as_deref(), &self.layout, pick, cx);
        }
        let is_empty = items.is_empty();
        let reset = matches!(kind, Use::Kind(_)).then(|| {
            ui::menu_item("same", "Как для картинок", cx)
                .child(div().flex_1().child(ui::text("Как для картинок")))
                .child(tick(is_common))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.picking = None;
                    edit_settings(cx, |settings| kind.set(settings, None));
                    cx.notify();
                }))
        });
        let list = deferred(
            ui::menu(cx)
                .absolute()
                .map(|menu| {
                    if *is_up {
                        menu.bottom(relative(1.0)).mb(px(4.0))
                    } else {
                        menu.top(relative(1.0)).mt(px(4.0))
                    }
                })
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
                        .max_h(*height)
                        .overflow_y_scroll()
                        .children(reset)
                        .children(items)
                        .when(is_empty, |list| {
                            list.child(div().p(px(10.0)).text_color(c.dim).child(ui::text(empty)))
                        }),
                )
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                    cx.stop_propagation();
                    view.picking = None;
                    cx.notify();
                })),
        )
        .with_priority(1);
        Some(list.into_any_element())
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

    /// Строка «Чат»: провайдер и модель, меню то же, что под полем ввода.
    fn chat_item(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let (provider, model) = providers::chosen(&hub(cx).settings);
        let own = provider.as_ref().map(|_| "Как решит сам".to_owned());
        let model = model.or(own).unwrap_or_else(|| "Не выбрана".into());
        div()
            .relative()
            .border_b_1()
            .border_color(c.line)
            .child(
                div()
                    .id("chat")
                    .min_h(px(44.0))
                    .px(px(14.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .rounded(px(9.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(c.stage))
                    .child(div().w(px(118.0)).flex_none().child(ui::text("Чат")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .gap(px(7.0))
                            .children(provider.map(|name| {
                                div().flex_none().text_color(c.dim).child(ui::text(format!("{name} ·")))
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(ui::text(model)),
                            ),
                    )
                    .child(ui::icon("chevron-down", 16.0, c.ink))
                    .on_click(cx.listener(|view, event, window, cx| view.pick_chat(event, window, cx))),
            )
            .children(self.model_list(Use::Agent, true, cx))
    }

    /// Установлен ли агент, выполнен ли вход и под каким аккаунтом.
    fn agents(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let c = colors(cx);
        let providers = cx.global::<Providers>();
        let found = AcpKind::ALL.map(|kind| {
            let state = providers.latest(kind).cloned();
            let failure = providers.failure(kind).map(str::to_owned);
            (kind, state, providers.is_signing(kind), providers.is_checking(kind), failure)
        });
        let rows =
            found.into_iter().enumerate().map(|(i, (kind, state, is_signing, is_checking, failure))| {
                let mut trouble = false;
                let note = match &state {
                    _ if is_signing => "Жду вход в браузере…".to_owned(),
                    _ if is_checking => "Проверяю вход…".to_owned(),
                    None => "Проверяю…".to_owned(),
                    Some(Ok(AgentState::NotInstalled)) => format!(
                        "Не установлен. {}",
                        match kind {
                            AcpKind::Claude => "Нужен Node.js",
                            AcpKind::Codex => "npm install -g @agentclientprotocol/codex-acp",
                            AcpKind::Antigravity => "Установите CLI agy",
                            AcpKind::Grok => "Установите CLI grok",
                            AcpKind::Muse => "Установите CLI muse",
                        }
                    ),
                    Some(Ok(AgentState::SignedOut)) => {
                        trouble = failure.is_some();
                        failure.unwrap_or_else(|| "Не вошли".into())
                    }
                    Some(Ok(AgentState::Ready { account: Some(account), .. })) => {
                        format!("Вы вошли: {account}")
                    }
                    Some(Ok(AgentState::Ready { .. })) => "Готов отвечать".to_owned(),
                    Some(Err(why)) => {
                        trouble = true;
                        why.clone()
                    }
                };
                let signed_out =
                    matches!(state, Some(Ok(AgentState::SignedOut))) && !is_signing && !is_checking;
                let ready = matches!(state, Some(Ok(AgentState::Ready { .. })));
                row()
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(c.line)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::MEDIUM).child(ui::text(kind.name())))
                            .child(hint(note, cx).when(trouble, |note| note.text_color(c.bad))),
                    )
                    .children(ready.then(|| ui::icon("check", 18.0, c.ok)))
                    .children(is_signing.then(|| {
                        ui::quiet(("sign-in-stop", i), "Отменить", cx)
                            .on_click(cx.listener(move |_, _, _, cx| providers::cancel_sign_in(kind, cx)))
                    }))
                    .children(signed_out.then(|| {
                        ui::outlined(kind.name(), "Войти", cx)
                            .h(px(30.0))
                            .on_click(cx.listener(move |_, _, _, cx| providers::sign_in(kind, cx)))
                    }))
                    // Место под «…» сервиса: галочки и кнопки стоят в одну колонку.
                    .child(div().w(px(28.0)).flex_none())
            });
        rows.collect()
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
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(ui::text("Запоминать из разговоров"))
                    .child(hint("Делает платные запросы к модели сервиса.", cx)),
            )
            .child(ui::segments(cx).flex_none().child(choice(false, "Да", cx)).child(choice(true, "Нет", cx)))
    }

    fn publishing_page(&self, cx: &mut Context<Self>) -> Div {
        let choice = |value: Way, label: &'static str, cx: &mut Context<Self>| {
            ui::segment(label, label, self.wants == value, cx)
                .flex_1()
                .h(px(30.0))
                .on_click(cx.listener(move |view, _, window, cx| view.set_publishing(value, window, cx)))
        };
        let page =
            div().flex().flex_col().gap(px(10.0)).child(part("Как выходят посты", cx).pt_0().pb_0()).child(
                ui::segments(cx)
                    .child(choice(Way::Hand, "Вручную", cx))
                    .children(cloud().map(|_| choice(Way::Cloud, "Через lasysmm", cx)))
                    .child(choice(Way::Own, "Через свой сервер", cx)),
            );
        let left = if hub(cx).settings.publishes { 0 } else { self.waiting(cx) };
        let left = (left > 0).then(|| {
            hint(format!("Уже на сервере: {left}. Они выйдут сами, пока не уберёте из расписания."), cx)
        });
        if self.wants == Way::Cloud {
            return page.child(self.cloud_card(cx)).children(left);
        }
        if self.wants == Way::Hand {
            return page
                .child(hint("В назначенное время придёт напоминание. Файл и подпись будут готовы.", cx))
                .children(left);
        }
        if Way::of(&hub(cx).settings) == Way::Own && !self.has_server_form {
            let is_broken = matches!(self.server_state, Some(Err(_)));
            return page.child(self.server_card(cx)).when(!is_broken, |page| {
                page.child(hint("Посты выйдут сами, даже если компьютер выключен.", cx))
            });
        }
        page.child(self.server_form(cx)).when(!hub(cx).settings.publishes, |page| {
            page.child(hint(
                "Пока сервер не подключён, посты остаются за вами: в срок придёт напоминание.",
                cx,
            ))
            .children(left)
        })
    }

    fn cloud_card(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let is_on = Way::of(&hub(cx).settings) == Way::Cloud;
        let is_checking = self.server_check.is_some();
        let trouble = self.server_state.as_ref().and_then(|state| state.as_ref().err()).cloned();
        let state = match (is_on, is_checking) {
            (true, _) => "Публикация подключена",
            (_, true) => "Подключаю…",
            _ => "Публикация не подключена",
        };
        let line = row()
            .child(div().flex_1().min_w_0().font_weight(FontWeight::MEDIUM).child(ui::text(state)))
            .children(is_checking.then(|| ui::spinner(16.0, cx)))
            .children((is_on && !is_checking && trouble.is_none()).then(|| ui::icon("check", 18.0, c.ok)))
            .when(is_on && !is_checking && !self.is_leaving, |line| {
                line.child(ui::quiet("cloud-leave", "Отключить", cx).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.is_leaving = true;
                        cx.notify();
                    },
                )))
            });
        let asking = self.is_leaving.then(|| {
            row()
                .border_t_1()
                .border_color(c.line)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .py(px(8.0))
                        .child(ui::text("Отключить и стереть с сервера доступ к Инстаграму?")),
                )
                .child(
                    ui::outlined("cloud-leave-yes", "Отключить", cx)
                        .h(px(30.0))
                        .on_click(cx.listener(|view, _, window, cx| view.leave_cloud(window, cx))),
                )
                .child(ui::quiet("cloud-leave-no", "Отмена", cx).on_click(cx.listener(|view, _, _, cx| {
                    view.is_leaving = false;
                    cx.notify();
                })))
        });
        let is_broken = trouble.is_some();
        let trouble = trouble.map(|error| {
            row()
                .border_t_1()
                .border_color(c.line)
                .child(div().flex_1().min_w_0().py(px(8.0)).text_color(c.bad).child(ui::text(error)))
                .child(ui::outlined("cloud-again", "Повторить", cx).h(px(30.0)).on_click(cx.listener(
                    |view, _, window, cx| {
                        if view.has_stayed {
                            view.leave_cloud(window, cx)
                        } else {
                            view.join_cloud(window, cx)
                        }
                    },
                )))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(card(cx).child(line).children(asking).children(trouble))
            .when(is_on && !is_broken, |page| {
                page.child(hint("Посты выйдут сами, даже если компьютер выключен.", cx))
            })
    }

    fn server_card(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let address = hub(cx).settings.server.clone().unwrap_or_default();
        let trouble = self.server_state.as_ref().and_then(|state| state.as_ref().err()).cloned();
        let line = row()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(ui::text(address.split("://").last().unwrap_or_default().to_owned())),
            )
            .children(self.server_check.is_some().then(|| ui::spinner(16.0, cx)))
            .children(matches!(self.server_state, Some(Ok(()))).then(|| ui::icon("check", 18.0, c.ok)))
            .child(
                ui::quiet("server-change", "Изменить", cx)
                    .on_click(cx.listener(|view, _, _, cx| view.change_server(cx))),
            );
        card(cx).child(line).children(trouble.map(|error| {
            let needs_key = [NO_SERVER_KEY, WRONG_SERVER_KEY].contains(&error.as_str());
            row()
                .border_t_1()
                .border_color(c.line)
                .child(div().flex_1().min_w_0().py(px(8.0)).text_color(c.bad).child(ui::text(error)))
                .child(
                    ui::outlined("server-again", if needs_key { "Сменить ключ" } else { "Повторить" }, cx)
                        .h(px(30.0))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if needs_key {
                                view.change_server(cx);
                                view.server_key.update(cx, |input, cx| input.focus(window, cx));
                            } else {
                                view.save_server(window, cx);
                            }
                        })),
                )
        }))
    }

    fn server_form(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let trouble = self.server_state.as_ref().and_then(|state| state.as_ref().err()).cloned();
        // Адрес стёрли: свой сервер можно убрать.
        let is_removal = self.server_check.is_none()
            && hub(cx).settings.server.as_ref().is_some_and(|url| Some(url) != cloud().as_ref())
            && self.server.read(cx).value().trim().is_empty();
        let label = match self.server_check.is_some() {
            true => "Проверяю…",
            false if is_removal => "Убрать сервер",
            false => "Подключить",
        };
        let field = |label: &'static str, input: Input| line(label).child(boxed(input, cx).flex_1());
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(field("Адрес", Input::new(&self.server).aria_label("Сервер публикации").appearance(false)))
            .child(field("Ключ", Input::new(&self.server_key).aria_label("Ключ сервера").appearance(false)))
            .child(
                div()
                    .pl(px(LABEL))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(ui::primary("server-connect", label, cx).on_click(cx.listener(
                        move |view, _, window, cx| {
                            if is_removal {
                                view.remove_server(cx);
                            } else {
                                view.save_server(window, cx);
                            }
                        },
                    )))
                    .when(self.has_server_form, |buttons| {
                        buttons.child(
                            ui::quiet("server-no", "Отмена", cx).on_click(
                                cx.listener(|view, _, window, cx| view.forget_server_form(window, cx)),
                            ),
                        )
                    }),
            )
            .children(trouble.map(|error| div().pl(px(LABEL)).text_color(c.bad).child(ui::text(error))))
    }

    fn search_part(&self, cx: &mut Context<Self>) -> Div {
        let settings = &hub(cx).settings;
        let is_usual = settings.search == Search::Usual;
        let state = match (self.search_saved, settings.has_usual_search()) {
            (true, _) => "Сохранён",
            (_, true) => "Не вписан, пока ищет обычный",
            _ => "Не вписан, поиска пока нет",
        };
        let part = div().flex().flex_col().gap(px(10.0)).child(self.search_choice(cx));
        if is_usual {
            return part.child(self.search_note(cx));
        }
        let key = row().child(div().flex_none().child(ui::text("Ключ")));
        part.child(card(cx).child(if self.has_search_form {
            let input = Input::new(&self.search_key).aria_label("Ключ поиска").appearance(false);
            key.child(boxed(input, cx).h(px(32.0)).flex_1().min_w_0()).child(
                ui::outlined("search-save", "Сохранить", cx)
                    .h(px(30.0))
                    .on_click(cx.listener(|view, _, window, cx| view.save_search_key(window, cx))),
            )
        } else {
            let label = if self.search_saved { "Сменить ключ" } else { "Вписать ключ" };
            key.child(div().flex_1().min_w_0().child(hint(state, cx))).child(
                ui::outlined("search-change", label, cx).h(px(30.0)).on_click(cx.listener(
                    |view, _, window, cx| {
                        view.has_search_form = true;
                        view.search_key.update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    },
                )),
            )
        }))
    }

    fn models_page(&self, cx: &mut Context<Self>) -> Div {
        let [_, images, video, music, voice] = MODELS;
        let [images, video, music, voice] =
            [images, video, music, voice].map(|(kind, label)| self.model_item(kind, label, cx));
        let has_agent = hub(cx).settings.acp.is_some();
        let background = has_agent.then(|| self.model_item(Use::Agent, "Фоновые задачи", cx));
        div()
            .child(part("Модели", cx).pt_0())
            .child(
                card(cx)
                    .child(self.chat_item(cx))
                    .children(background)
                    .child(images)
                    .child(self.kinds(cx))
                    .child(video)
                    .child(music)
                    .child(voice.border_b_0()),
            )
            .children(has_agent.then(|| {
                let note = "Фоновые задачи: поиск в интернете, темы, память, звук из видео. Агент отвечает только в чате.";
                hint(note, cx).pt(px(10.0))
            }))
    }

    fn connections_page(&self, cx: &mut Context<Self>) -> Div {
        div()
            .child(part("Провайдеры", cx).pt_0())
            .child(self.providers(cx))
            .child(part("Поиск", cx))
            .child(self.search_part(cx))
    }

    fn memory_page(&self, cx: &mut Context<Self>) -> Div {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.memory_switch(cx))
            .child(part("Правила для всех клиентов", cx))
            .child(
                card(cx).flex_1().min_h_0().px(px(6.0)).py(px(8.0)).child(
                    Textarea::new(&self.memory)
                        .aria_label("Правила для всех клиентов")
                        .appearance(false)
                        .h_full()
                        .text_size(px(15.0))
                        .line_height(px(25.0)),
                ),
            )
    }

    fn theme_row(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let now = hub(cx).settings.theme;
        let themes = [(Theme::System, "Как в системе"), (Theme::Light, "Светлая"), (Theme::Dark, "Тёмная")];
        let name = themes.iter().find(|(theme, _)| *theme == now).map(|(_, name)| *name);
        let menu = self.has_theme_menu.then(|| {
            let items = themes.map(|(theme, name)| {
                ui::menu_item(name, name, cx)
                    .child(div().flex_1().child(ui::text(name)))
                    .children((theme == now).then(|| ui::icon("check", 16.0, c.ink)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.has_theme_menu = false;
                        edit_settings(cx, |settings| settings.theme = theme);
                        cx.notify();
                    }))
            });
            let list = ui::menu(cx)
                .absolute()
                .bottom(relative(1.0))
                .mb(px(4.0))
                .left_0()
                .right_0()
                .children(items)
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    // Нажатие, что закрыло список, до кнопки не доходит: иначе она открыла бы его снова.
                    cx.stop_propagation();
                    view.has_theme_menu = false;
                    cx.notify();
                }));
            deferred(list).with_priority(1)
        });
        div()
            .relative()
            .child(
                sidebar::row("theme", false, cx)
                    .child(div().flex_1().child(ui::text("Тема")))
                    .child(div().text_color(c.dim).children(name.map(ui::text)))
                    .child(ui::icon("chevron-down", 16.0, c.ink))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.has_theme_menu = !view.has_theme_menu;
                        cx.notify();
                    })),
            )
            .children(menu)
    }

    fn side(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let is_troubled = |page: Page| match page {
            Page::Connections => self.known.iter().any(|known| known.models.is_err()),
            Page::Publishing => {
                hub(cx).settings.publishes
                    && matches!(self.server_state, Some(Err(_)))
                    && !self.has_server_form
            }
            _ => false,
        };
        let troubled = PAGES.map(|(page, _)| is_troubled(page));
        let rows = PAGES.iter().zip(troubled).map(|(&(page, label), is_troubled)| {
            sidebar::row(label, self.page == page, cx)
                .child(div().flex_1().child(ui::text(label)))
                .children(is_troubled.then(|| div().size(px(7.0)).rounded_full().bg(c.bad)))
                .on_click(cx.listener(move |view, _, _, cx| view.turn_to(page, cx)))
        });
        let rows: Vec<_> = rows.collect();
        div()
            .w(px(196.0))
            .flex_none()
            .h_full()
            .bg(c.side)
            .border_r_1()
            .border_color(c.line)
            .flex()
            .flex_col()
            .child(div().flex_1().p(px(12.0)).flex().flex_col().gap(px(4.0)).children(rows))
            .child(
                div()
                    .px(px(12.0))
                    .pt(px(10.0))
                    .pb(px(16.0))
                    .border_t_1()
                    .border_color(c.line)
                    .child(self.theme_row(cx))
                    .child(hint(concat!("Версия ", env!("CARGO_PKG_VERSION")), cx).px(px(10.0))),
            )
    }
}

/// Ширина подписи слева от поля.
const LABEL: f32 = 124.0;

const MODELS: [(Use, &str); 5] = [
    (Use::Agent, "Чат"),
    (Use::Images, "Картинки"),
    (Use::Video, "Видео"),
    (Use::Music, "Музыка"),
    (Use::Voice, "Голос"),
];

fn part(name: &'static str, cx: &App) -> Div {
    div()
        .flex_none()
        .pt(px(24.0))
        .pb(px(10.0))
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(colors(cx).dim)
        .child(ui::text(name))
}

fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(px(13.0)).text_color(colors(cx).dim).child(ui::text(text))
}

fn card(cx: &App) -> Div {
    div().rounded(px(10.0)).border_1().border_color(colors(cx).line)
}

fn row() -> Div {
    div().min_h(px(44.0)).px(px(14.0)).flex().items_center().gap(px(10.0))
}

fn line(label: &'static str) -> Div {
    div().flex().items_center().child(div().w(px(LABEL)).flex_none().child(ui::text(label)))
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

pub fn service_name(url: &str) -> String {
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
        let content = match self.page {
            Page::Models => self.models_page(cx),
            Page::Connections => self.connections_page(cx),
            Page::Publishing => self.publishing_page(cx),
            Page::Memory => self.memory_page(cx),
            Page::Spend => self.spend_page(cx),
        };
        // У каждого раздела своя прокрутка.
        let id = PAGES.iter().find(|(page, _)| *page == self.page).map_or("", |(_, label)| *label);
        let body = div()
            .id(SharedString::from(format!("page-{id}")))
            .flex_1()
            .min_h_0()
            .p(px(28.0))
            .when(self.page != Page::Memory, |body| body.overflow_y_scroll())
            .child(content);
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::text("Настройки")),
                    ),
            )
            .child(
                div().flex_1().min_h_0().flex().child(self.side(cx)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .children(self.error.clone().map(|error| {
                            div().px(px(28.0)).pt(px(14.0)).text_color(c.bad).child(ui::text(error))
                        }))
                        .child(body),
                ),
            )
            .child(ui::selection_guard(&self.focus))
            .into_any_element()
    }
}
