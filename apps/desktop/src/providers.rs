use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures::future::{AbortHandle, abortable};
use gpui::{
    AnyElement, App, BorrowAppContext, Context, FontWeight, Global, SharedString, Window, div, prelude::*, px,
};
use lasysmm_core::RUNTIME;
use lasysmm_core::acp::{self, AgentState};
use lasysmm_core::settings::{AcpKind, AcpModel, Model, Settings};

use crate::hub::{edit_settings, hub};
use crate::settings::{Known, Use, found, service_name};
use crate::theme::colors;
use crate::ui;

const AGENTS: [AcpKind; 2] = [AcpKind::Claude, AcpKind::Codex];
/// Эти модели сервиса видны в меню сразу, остальные — по «Все модели».
const COMMON: [&str; 4] = [
    "google/gemini-helium",
    "anthropic/claude-opus-5.6",
    "anthropic/claude-sonnet-5.6",
    "anthropic/claude-haiku-5.5",
];
const SHORT_LIST: usize = 5;
const MOST_ROWS: usize = 60;

pub type State = Result<AgentState, String>;

/// Агенты на этом компьютере: одно знание на оба окна.
#[derive(Default)]
pub struct Providers {
    states: BTreeMap<AcpKind, State>,
    /// Ответ поверх показанного списка ждёт следующего вопроса: строки не переезжают под курсором.
    fresh: BTreeMap<AcpKind, State>,
    /// Номер последнего вопроса: ответы на прежние не в счёт.
    asking: BTreeMap<AcpKind, u64>,
    asked: u64,
    signing: BTreeMap<AcpKind, AbortHandle>,
    /// Вход прошёл, ждём, увидит ли его агент.
    signed: BTreeSet<AcpKind>,
    failed: BTreeMap<AcpKind, String>,
}

impl Global for Providers {}

impl Providers {
    pub fn state(&self, kind: AcpKind) -> Option<&State> {
        self.states.get(&kind)
    }

    /// Последний ответ, даже если в открытом меню ещё прежний.
    pub fn latest(&self, kind: AcpKind) -> Option<&State> {
        self.fresh.get(&kind).or_else(|| self.states.get(&kind))
    }

    /// Вход прошёл, агент ещё не ответил.
    pub fn is_checking(&self, kind: AcpKind) -> bool {
        self.signed.contains(&kind)
    }

    pub fn is_signing(&self, kind: AcpKind) -> bool {
        self.signing.contains_key(&kind)
    }

    /// Чем кончился прошлый вход, если не вышел.
    pub fn failure(&self, kind: AcpKind) -> Option<&str> {
        self.failed.get(&kind).map(String::as_str)
    }
}

pub fn ask(cx: &mut App) {
    for kind in AGENTS {
        ask_one(kind, false, cx);
    }
}

/// При запуске — только выбранного: проверка остальных может скачать агента, которого никто не просил.
pub fn ask_chosen(cx: &mut App) {
    if let Some(kind) = hub(cx).settings.acp {
        ask_one(kind, false, cx);
    }
}

/// `again` — спросить заново, даже если ответа на прошлый вопрос ещё нет.
fn ask_one(kind: AcpKind, again: bool, cx: &mut App) {
    let folder = hub(cx).store.root().join("acp");
    let number = cx.update_global(|providers: &mut Providers, _| {
        if let Some(fresh) = providers.fresh.remove(&kind) {
            providers.states.insert(kind, fresh);
        }
        // Прежнюю беду не показываем: идёт новая попытка.
        if providers.states.get(&kind).is_some_and(Result::is_err) {
            providers.states.remove(&kind);
        }
        if !again && providers.asking.contains_key(&kind) {
            return None;
        }
        providers.asked += 1;
        providers.asking.insert(kind, providers.asked);
        Some(providers.asked)
    });
    let Some(number) = number else { return };
    let asked = RUNTIME.spawn(async move { acp::probe(kind, &folder).await });
    cx.spawn(async move |cx| {
        let state = match asked.await {
            Ok(state) => state.map_err(|error| error.to_string()),
            Err(_) => Err("Проверка прервалась".into()),
        };
        cx.update(|cx| {
            cx.update_global(|providers: &mut Providers, _| {
                if providers.asking.get(&kind) != Some(&number) {
                    return;
                }
                providers.asking.remove(&kind);
                if providers.signed.remove(&kind) && state == Ok(AgentState::SignedOut) {
                    let why = format!("Вход прошёл, но {} его не видит", kind.name());
                    providers.failed.insert(kind, why);
                }
                let is_ready = |state: &State| matches!(state, Ok(AgentState::Ready { .. }));
                if is_ready(&state) {
                    providers.failed.remove(&kind);
                }
                // Придерживается только новый список поверх показанного, потеря входа видна сразу.
                if is_ready(&state) && providers.states.get(&kind).is_some_and(is_ready) {
                    providers.fresh.insert(kind, state);
                } else {
                    providers.fresh.remove(&kind);
                    providers.states.insert(kind, state);
                }
            });
        });
    })
    .detach();
}

pub fn sign_in(kind: AcpKind, cx: &mut App) {
    if cx.global::<Providers>().is_signing(kind) {
        return;
    }
    let folder = hub(cx).store.root().join("acp");
    let (signing, stop) = abortable(async move { acp::sign_in(kind, &folder).await });
    let asked = RUNTIME.spawn(signing);
    cx.update_global(|providers: &mut Providers, _| {
        providers.failed.remove(&kind);
        providers.signing.insert(kind, stop);
    });
    cx.spawn(async move |cx| {
        let done = match asked.await {
            Ok(Ok(done)) => done.map_err(|error| error.to_string()),
            // Отменили сами.
            Ok(Err(_)) => return,
            Err(_) => Err("Вход прервался".into()),
        };
        cx.update(|cx| {
            cx.update_global(|providers: &mut Providers, _| {
                providers.signing.remove(&kind);
                match done {
                    Ok(()) => drop(providers.signed.insert(kind)),
                    Err(why) => drop(providers.failed.insert(kind, why)),
                }
            });
            ask_one(kind, true, cx);
        });
    })
    .detach();
}

/// Брошенный вход закрывает его программу.
pub fn cancel_sign_in(kind: AcpKind, cx: &mut App) {
    cx.update_global(|providers: &mut Providers, _| {
        if let Some(task) = providers.signing.remove(&kind) {
            task.abort();
        }
    });
}

/// Строка меню моделей чата.
#[derive(Clone)]
pub enum Pick {
    Model(Model),
    Agent(AcpKind, Option<AcpModel>),
    SignIn(AcpKind),
    CancelSignIn(AcpKind),
    /// Спросить модели сервиса ещё раз.
    Retry,
    /// Показать все модели сервиса с этим адресом.
    All(String),
    Connect,
}

/// Выбор в меню один на все чаты.
pub fn choose(pick: Pick, cx: &mut App) {
    match pick {
        Pick::Model(model) => edit_settings(cx, |settings| {
            settings.agent = Some(model);
            settings.acp = None;
        }),
        Pick::Agent(kind, model) => edit_settings(cx, |settings| {
            settings.acp = Some(kind);
            match model {
                Some(model) => settings.acp_models.insert(kind, model),
                None => settings.acp_models.remove(&kind),
            };
        }),
        Pick::SignIn(kind) => sign_in(kind, cx),
        Pick::CancelSignIn(kind) => cancel_sign_in(kind, cx),
        Pick::Connect => crate::settings::open(Some(crate::settings::Page::Connections), cx),
        Pick::All(_) | Pick::Retry => {}
    }
}

/// Кто отвечает в чате: имя агента или сервиса и модель.
pub fn chosen(settings: &Settings) -> (Option<String>, Option<String>) {
    if let Some(kind) = settings.acp {
        let model = settings.acp_models.get(&kind).map(|model| model.name.clone());
        return (Some(kind.name().to_owned()), model);
    }
    let model = settings.agent.as_ref();
    (model.map(|model| service_name(&model.service)), model.map(|model| model.name.clone()))
}

/// Группы по провайдерам: сначала установленные агенты, потом сервисы моделей.
pub fn chat_rows<V: 'static>(
    known: &[Known],
    failed: &[(String, String)],
    words: &str,
    all: Option<&str>,
    layout: &Rc<RefCell<Layout>>,
    on_pick: impl Fn(&mut V, Pick, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Vec<AnyElement> {
    let c = colors(cx);
    let words = words.trim().to_lowercase();
    let is_found = |name: &str| {
        let name = name.to_lowercase();
        words.split_whitespace().all(|word| name.contains(word))
    };
    let settings = hub(cx).settings.clone();
    let mut lines = Vec::new();
    let mut is_loading = false;
    // Только читаем: `default_global` при отрисовке заставил бы окна рисоваться без конца.
    let providers = cx.global::<Providers>();
    for kind in AGENTS {
        let is_whole = is_found(kind.name());
        let mut group = Vec::new();
        if providers.is_signing(kind) {
            group.push(Line::Note("Жду вход в браузере…".into()));
            group.push(Line::Action("Отменить вход".into(), Pick::CancelSignIn(kind)));
        } else if providers.is_checking(kind) {
            group.push(Line::Note("Проверяю вход…".into()));
        } else {
            match providers.state(kind) {
                None => group.push(Line::Note("Загружаю модели".into())),
                Some(Ok(AgentState::NotInstalled)) => {}
                Some(Ok(AgentState::SignedOut)) => {
                    group.extend(providers.failure(kind).map(|why| Line::Trouble(why.to_owned())));
                    let label = format!("Войти в {}…", kind.name());
                    group.push(Line::Action(label, Pick::SignIn(kind)));
                }
                Some(Err(why)) => group.push(Line::Trouble(why.clone())),
                Some(Ok(AgentState::Ready { models, .. })) => {
                    let current = settings.acp_models.get(&kind).map(|model| model.id.as_str());
                    let is_on = |id: Option<&str>| settings.acp == Some(kind) && current == id;
                    let own = format!("Как решит {}", kind.name());
                    if is_whole || is_found(&own) {
                        group.push(Line::Model(own, String::new(), is_on(None), Pick::Agent(kind, None)));
                    }
                    for model in models.iter().filter(|model| is_whole || is_found(&model.name)) {
                        let pick = Pick::Agent(kind, Some(model.clone()));
                        let is_on = is_on(Some(&model.id));
                        group.push(Line::Model(model.name.clone(), String::new(), is_on, pick));
                    }
                }
            }
        }
        let is_shown =
            words.is_empty() || is_whole || group.iter().any(|line| matches!(line, Line::Model(..)));
        is_loading |= providers.is_checking(kind) || providers.state(kind).is_none();
        if is_shown && !group.is_empty() {
            lines.push(Line::Head(kind.name().to_owned()));
            lines.extend(group);
        }
    }
    let current = settings.agent.as_ref().filter(|_| settings.acp.is_none());
    for service in &settings.services {
        let name = service_name(&service.url);
        let is_whole = is_found(&name);
        let listed = known.iter().find(|known| known.service.url == service.url);
        let search = if is_whole { "" } else { words.as_str() };
        let mut models: Vec<_> = found(known, settings.services.len(), Use::Agent, search)
            .filter(|(model, ..)| model.service == service.url)
            .collect();
        let is_on = |model: &Model| {
            current.is_some_and(|current| (&current.service, &current.id) == (&model.service, &model.id))
        };
        let is_short = words.is_empty() && all != Some(service.url.as_str()) && models.len() > SHORT_LIST;
        if is_short {
            // Выбранная и привычные сверху, остальное место — первые по списку.
            models.sort_by_key(|(model, ..)| {
                let common = COMMON.iter().position(|id| *id == model.id);
                (!is_on(model), common.unwrap_or(COMMON.len()))
            });
            models.truncate(SHORT_LIST);
        }
        let mut group = Vec::new();
        is_loading |= listed.is_none() && !failed.iter().any(|(url, _)| *url == service.url);
        match listed.map(|known| &known.models) {
            None if failed.iter().any(|(url, _)| *url == service.url) => {
                let why = failed.iter().filter(|(url, _)| *url == service.url).map(|(_, why)| why.as_str());
                let why = why.collect::<Vec<_>>().join(". ");
                group.push(Line::Trouble(why));
                group.push(Line::Action("Повторить".into(), Pick::Retry));
            }
            None => group.push(Line::Note("Загружаю модели".into())),
            Some(Err(why)) => group.push(Line::Action(why.clone(), Pick::Connect)),
            Some(Ok(_)) => {
                let hidden = models.len().saturating_sub(MOST_ROWS);
                for (model, _, note) in models.into_iter().take(MOST_ROWS) {
                    let is_on = is_on(&model);
                    group.push(Line::Model(model.name.clone(), note, is_on, Pick::Model(model)));
                }
                if hidden > 0 {
                    group.push(Line::Note("Остальные — через поиск".into()));
                }
                if is_short {
                    let label = format!("Все модели {name}…");
                    group.push(Line::Action(label, Pick::All(service.url.clone())));
                }
            }
        }
        if !group.is_empty() && (words.is_empty() || is_whole || !matches!(group[0], Line::Note(_))) {
            lines.push(Line::Head(name));
            lines.extend(group);
        }
    }
    if !words.is_empty() && lines.is_empty() {
        let note =
            if is_loading { "Загружаю модели" } else { "Такой модели нет" };
        lines.push(Line::Note(note.into()));
    }
    lines.push(Line::Action("Добавить провайдера…".into(), Pick::Connect));
    layout.borrow_mut().show(&words, all, lines.iter().map(Line::text));

    lines
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
            let on_pick = on_pick.clone();
            let layout = layout.clone();
            let plain = |text: String| div().px(px(10.0)).py(px(6.0)).child(ui::text(text));
            match line {
                Line::Head(name) => div()
                    .px(px(10.0))
                    .pt(px(8.0))
                    .pb(px(2.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.dim)
                    .child(ui::text(name))
                    .into_any_element(),
                Line::Note(text) => plain(text).text_color(c.dim).into_any_element(),
                Line::Trouble(text) => plain(text).text_color(c.bad).into_any_element(),
                Line::Action(label, pick) => ui::menu_item(("chat-action", i), label.clone(), cx)
                    .text_color(c.dim)
                    .child(div().flex_1().min_w_0().truncate().child(ui::text(label)))
                    .on_click(cx.listener(move |view, _, window, cx| on_pick(view, pick.clone(), window, cx)))
                    .into_any_element(),
                Line::Model(name, note, is_on, pick) => {
                    let label: SharedString = format!("{name} {note}").trim().to_owned().into();
                    ui::menu_item(("chat-model", i), label, cx)
                        .aria_selected(is_on)
                        .child(div().flex_1().min_w_0().truncate().child(ui::text(name)))
                        .child(div().flex_none().text_size(px(13.0)).text_color(c.dim).child(ui::text(note)))
                        .child(
                            div()
                                .w(px(16.0))
                                .flex_none()
                                .children(is_on.then(|| ui::icon("check", 16.0, c.ink))),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if !layout.borrow().has_just_moved() {
                                on_pick(view, pick.clone(), window, cx);
                            }
                        }))
                        .into_any_element()
                }
            }
        })
        .collect()
}

/// Что сейчас стоит в меню: клик сразу после того, как строки переехали сами, не выбирает модель.
#[derive(Default)]
pub struct Layout {
    asked: (String, Option<String>),
    rows: Vec<String>,
    moved: Option<Instant>,
}

impl Layout {
    fn show<'a>(&mut self, words: &str, all: Option<&str>, rows: impl Iterator<Item = &'a str>) {
        let asked = (words.to_owned(), all.map(str::to_owned));
        let rows: Vec<String> = rows.map(str::to_owned).collect();
        if asked != self.asked {
            // Строки поменял сам человек: поиском или «Все модели».
            self.moved = None;
        } else if !self.rows.is_empty() && rows != self.rows {
            self.moved = Some(Instant::now());
        }
        (self.asked, self.rows) = (asked, rows);
    }

    fn has_just_moved(&self) -> bool {
        self.moved.is_some_and(|at| at.elapsed() < Duration::from_millis(500))
    }
}

enum Line {
    Head(String),
    Note(String),
    Trouble(String),
    Action(String, Pick),
    /// Имя, цена, выбрана ли.
    Model(String, String, bool, Pick),
}

impl Line {
    fn text(&self) -> &str {
        match self {
            Self::Head(text) | Self::Note(text) | Self::Trouble(text) => text,
            Self::Action(text, _) | Self::Model(text, ..) => text,
        }
    }
}
