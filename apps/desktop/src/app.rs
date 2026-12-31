use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui::{
    AnimationExt, AnyElement, App, Axis, Bounds, Context, Div, DragMoveEvent, Entity, ExternalPaths,
    FocusHandle, FontWeight, Hsla, MouseButton, Pixels, ScrollHandle, SpringAnimation, SpringConfig,
    Subscription, Task, TitlebarOptions, Window, actions, deferred, div, point, prelude::*, px,
};
use gpui_base::ElementExt as _;
use gpui_component::input::{InputEvent, RopeExt, TextareaState};
use gpui_component::resizable::{HandleEdge, resize_handle};
use gpui_component::{TitleBar, window_paddings};
use lasysmm_core::agent::{
    add_client, answer_proposal, choose_idea, folder_for, hand_over, open_folder, swap_section,
};
use lasysmm_core::library::{kind, make_poster};
use lasysmm_core::model::{Asked, Chat, ChatKind, Client, Draft, Mark, Message, Version};
use lasysmm_core::spend::{self, Entry, Kind};
use lasysmm_core::store::Store;
use lasysmm_core::{media, render, search};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::about::AboutEdit;
use crate::client_settings::Instructions;
use crate::editor::Field;
use crate::hand::Hand;
use crate::hub::{Hub, edit_settings, hub};
use crate::library::Library;
use crate::models::Catalog;
use crate::player::PlayerView;
use crate::providers::Providers;
use crate::release::Download;
use crate::release::{Login, ReleaseForm};
use crate::schedule::Schedule;
use crate::settings::{SettingsView, Use, Welcomed};
use crate::theme::{self, colors};
use crate::timeline::{Pull, Track};
use crate::trace::Trace;
use crate::ui;
use crate::voice::{Target, Trouble, Voice};

const DROP_FOLDER: &str = "Окно выбора папки не открылось. Перетащите папку мышью в это окно";

actions!(lasysmm, [OpenSettings, NewChat, SendAll, Escape, TogglePlay, CloseSettings, Quit]);

pub const BAR: f32 = 52.0;

/// Кнопки окна Mac высотой 14 px: по середине панели, слева тот же отступ, что сверху.
pub fn titlebar(height: f32) -> TitlebarOptions {
    let inset = px((height - 14.0) / 2.0);
    TitlebarOptions { traffic_light_position: Some(point(inset, inset)), ..TitleBar::title_bar_options() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Work,
    Schedule,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    List,
    Split,
    Schedule,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    New,
    NewClient,
    About,
    Library,
    ClientSettings,
    Chat(i64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Doomed {
    Chat(i64),
    Client(i64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Clients,
    Versions,
    About,
    /// Меню кадра карусели: версия, номер кадра и место клика.
    Slide(u32, usize, gpui::Point<gpui::Pixels>),
    Day,
    Time,
    /// Модели чата, открытая вкладка.
    Models(Use),
    /// Разбор расходов чата.
    Price,
}

/// Край панели, который тянут мышью.
#[derive(Clone, Copy)]
pub enum Edge {
    Side,
    Chat,
}

impl Edge {
    pub fn handle(self) -> impl IntoElement {
        let id = match self {
            Self::Side => "side-edge",
            Self::Chat => "chat-edge",
        };
        resize_handle(id, Axis::Horizontal).inside(HandleEdge::Trailing).on_drag(self, |edge, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| *edge)
        })
    }
}

impl Render for Edge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Чат, вопрос о заказе на экране и с какого времени он виден.
type Painted = (i64, Asked, Option<Instant>);

pub struct Workspace {
    pub tab: Tab,
    pub place: Place,
    pub clients: Vec<Client>,
    pub chats: Vec<Chat>,
    pub client: Option<Client>,
    pub versions: Vec<Version>,
    /// Платные запросы открытого чата.
    spent: Vec<Entry>,
    /// Сообщение, с которого начнётся новый клиент.
    fresh: Draft,
    pub composer: Entity<TextareaState>,
    pub menu: Option<Menu>,
    pub field: Option<Field>,
    pub open_steps: HashSet<usize>,
    pub open_groups: HashSet<String>,
    pub scroll: ScrollHandle,
    /// В базе уже может стоять новый вопрос.
    pub painted: Rc<RefCell<Option<Painted>>>,
    pub picture: Rc<Cell<Bounds<Pixels>>>,
    pub player: Option<Entity<PlayerView>>,
    pub track: Option<Track>,
    pub track_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub pull: Option<Pull>,
    /// Открытый кадр карусели.
    pub slide: usize,
    pub hand: Hand,
    /// Работа агента, как она видна на посте.
    pub trace: Trace,
    pub notice: Option<String>,
    /// Почему окно не закрылось: видно на любом экране, в отличие от notice.
    pub close_warning: Option<String>,
    pub voice: Option<Voice>,
    /// Сколько записей отдано на разбор.
    pub asked_voice: u64,
    pub troubles: HashMap<(i64, i64), Trouble>,
    /// Расшифровки, которые не записались в черновик.
    pub unsaved: HashMap<(i64, i64), (Target, String)>,
    /// Есть ли на экране поле сообщения: его ставит сама отрисовка поля.
    pub composer_shown: Cell<bool>,
    pub copied: Option<&'static str>,
    /// Что только что скачали: чат, версия и откуда, там это и видно.
    pub saved: Option<(i64, u32, Download)>,
    pub about_edit: Option<AboutEdit>,
    pub instructions: Option<Instructions>,
    /// Клиент, заведённый под брошенный файл ещё до первого сообщения.
    pub adopted: Option<i64>,
    /// Какой по счёту новый клиент: файлы, приложенные к прежнему, в этот не попадут.
    pub attempt: i64,
    /// Черновики, для которых ещё копируются файлы.
    importing: Vec<(i64, i64)>,
    pub is_closing: bool,
    /// Папка, которую человек выбрал для нового клиента.
    folder: Option<PathBuf>,
    pub release: Option<ReleaseForm>,
    pub login: Option<Login>,
    pub logins: u64,
    pub when_scroll: ScrollHandle,
    /// Чат или клиент, про которого спросили «Удалить?».
    pub deleting: Option<Doomed>,
    pub is_caption_open: bool,
    pub schedule: Schedule,
    /// Кадр поста на экране и прежняя версия под ним, из которой он проявляется.
    pub shown: Option<PathBuf>,
    pub under: Option<PathBuf>,
    /// Сколько сообщений и строк работы было, когда открыли страницу или чат: появляются только следующие.
    pub seen: (usize, usize),
    pub page: Page,
    turns: usize,
    pub shift: f32,
    pub library: Library,
    pub catalog: Catalog,
    pub focus: FocusHandle,
    welcome: Option<Entity<SettingsView>>,
    said: Option<(usize, usize)>,
    hint: &'static str,
    keep_widths: Option<Task<()>>,
    _watch: Task<()>,
    _subscriptions: Vec<Subscription>,
}

/// Завершение сигналом не проходит ни через окно, ни через «Выйти».
fn keep_on_signal(cx: &mut Context<Workspace>) {
    let heard = [SIGHUP, SIGINT, SIGTERM].into_iter().filter(|signal| !is_ignored(*signal));
    let mut signals = match Signals::new(heard) {
        Ok(signals) => signals,
        Err(error) => return tracing::warn!(error = error.to_string(), "сигналы завершения не слушаются"),
    };
    let (ask, asked) = oneshot::channel();
    std::thread::spawn(move || {
        let mut signals = signals.forever();
        let _ = signals.next().map(|_| ask.send(()));
        let first = Instant::now();
        // Закрытый терминал шлёт SIGHUP дважды подряд. Без сохранения выходим, только если приложение зависло.
        for _ in signals {
            if first.elapsed() > Duration::from_secs(15) {
                std::process::exit(1);
            }
        }
    });
    cx.spawn(async move |view, cx| {
        if asked.await.is_err() || view.update(cx, |view, cx| view.keep_all(cx)).is_err() {
            return;
        }
        // Правка кадра записывается, только когда версия соберётся.
        for _ in 0..100 {
            if !view.update(cx, |view, _| view.hand.is_building()).unwrap_or(false) {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(100)).await;
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Пуск через `nohup` или в фоне оставляет сигнал без действия: так и должно остаться.
fn is_ignored(signal: i32) -> bool {
    // SAFETY: все поля `sigaction` допускают нули.
    let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: без нового действия `sigaction` только читает прежнее.
    let is_read = unsafe { libc::sigaction(signal, std::ptr::null(), &mut old) } == 0;
    is_read && old.sa_sigaction == libc::SIG_IGN
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("Тема, идея или просто фото")
        });
        let subscriptions = vec![
            cx.subscribe_in(&composer, window, |view, _, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => view.send(window, cx),
                InputEvent::Blur => view.keep_text(cx),
                InputEvent::Change => hub(cx).agents.watch().typed(),
                _ => {}
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                let choice = hub(cx).settings.theme;
                theme::apply(choice, window.appearance(), cx);
            }),
            // Документ могли поправить в другом редакторе, а папки постов переименовать.
            cx.observe_window_activation(window, |view, window, cx| {
                if window.is_window_active() {
                    crate::motion::follow_system(cx);
                    if let Some(client) = &view.client {
                        let _ = hub(cx).store.relink(client.id);
                    }
                    view.reload(window, cx);
                    crate::release::sync(cx);
                } else {
                    view.keep_text(cx);
                    // Другое окно могло закрыть чат: вопрос увидят, когда вернутся.
                    if let Some((_, _, since)) = &mut *view.painted.borrow_mut() {
                        *since = None;
                    }
                }
            }),
            cx.on_app_quit(|view, cx| {
                view.keep_all(cx);
                async {}
            }),
            // Нажатая кнопка часто исчезает вместе с фокусом, а без фокуса молчат сочетания клавиш.
            cx.on_focus_lost(window, |view, window, cx| {
                if view.welcome.is_none()
                    && view.tab == Tab::Work
                    && matches!(view.place, Place::New | Place::Chat(_))
                {
                    view.composer.update(cx, |input, cx| input.focus(window, cx));
                } else {
                    view.focus.focus(window, cx);
                }
            }),
        ];
        keep_on_signal(cx);
        // Закрытое окно исчезает раньше, чем сработает on_app_quit.
        let closing = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            closing.update(cx, |view, cx| view.may_close(cx)).unwrap_or(true)
        });
        let quitting = cx.weak_entity();
        App::on_action(cx, move |_: &Quit, cx| {
            if quitting.update(cx, |view, cx| view.may_close(cx)).unwrap_or(true) {
                cx.quit();
            }
        });
        cx.observe_global::<Providers>(|_, cx| cx.notify()).detach();
        let mut changes = hub(cx).store.watch();
        let watch = cx.spawn_in(window, async move |view, cx| {
            while changes.changed().await.is_ok() {
                if view.update_in(cx, |view, window, cx| view.reload(window, cx)).is_err() {
                    return;
                }
                // Ход работы меняется часто, перечитывать базу чаще незачем.
                cx.background_executor().timer(Duration::from_millis(60)).await;
            }
        });
        // Строки с секундами: долгий шаг и запись голоса.
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let ticked = view.update(cx, |view: &mut Self, cx| {
                    let is_working =
                        matches!(view.place, Place::Chat(id) if hub(cx).agents.live(id).is_some());
                    if is_working || view.is_recording() {
                        cx.notify();
                    }
                });
                if ticked.is_err() {
                    return;
                }
            }
        })
        .detach();

        let mut view = Self {
            tab: Tab::Work,
            place: Place::New,
            clients: Vec::new(),
            chats: Vec::new(),
            client: None,
            versions: Vec::new(),
            spent: Vec::new(),
            fresh: Draft::default(),
            composer,
            menu: None,
            field: None,
            open_steps: HashSet::new(),
            open_groups: HashSet::new(),
            scroll: ScrollHandle::new(),
            painted: Rc::default(),
            picture: Rc::default(),
            player: None,
            track: None,
            track_bounds: Rc::default(),
            pull: None,
            slide: 0,
            hand: Hand::default(),
            trace: Trace::default(),
            notice: None,
            close_warning: None,
            voice: None,
            asked_voice: 0,
            troubles: HashMap::new(),
            unsaved: HashMap::new(),
            composer_shown: Cell::new(false),
            copied: None,
            saved: None,
            about_edit: None,
            instructions: None,
            adopted: None,
            attempt: 0,
            importing: Vec::new(),
            is_closing: false,
            folder: None,
            release: None,
            login: None,
            logins: 0,
            when_scroll: ScrollHandle::new(),
            deleting: None,
            is_caption_open: false,
            schedule: Schedule::new(window, cx),
            shown: None,
            under: None,
            seen: (0, 0),
            page: Page::List,
            turns: 0,
            shift: 0.0,
            library: Library::new(window, cx),
            catalog: Catalog::new(window, cx),
            focus: cx.focus_handle(),
            welcome: None,
            said: Some((0, 0)),
            hint: "",
            keep_widths: None,
            _watch: watch,
            _subscriptions: subscriptions,
        };
        view.arrive(Place::New, window, cx);
        let settings = &hub(cx).settings;
        if view.clients.is_empty() && settings.agent.is_none() && settings.acp.is_none() {
            let welcome = cx.new(|cx| SettingsView::welcome(window, cx));
            cx.subscribe_in(&welcome, window, |view, _, _: &Welcomed, window, cx| {
                view.welcome = None;
                view.go(Place::New, window, cx);
            })
            .detach();
            view.welcome = Some(welcome);
            // Поле ключа ещё не на экране: с фокусом в нём молчит Tab.
            view.focus.focus(window, cx);
        }
        view
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = hub(cx).clone();
        self.catalog.known.retain(|known| hub.settings.services.contains(&known.service));
        self.clients = hub.store.clients().unwrap_or_default();
        let before = std::mem::replace(&mut self.chats, hub.store.chats().unwrap_or_default());
        if self.tab == Tab::Schedule {
            let slot = |chat: &Chat| Some((chat.id, chat.kit.as_ref()?.at));
            let before: Vec<_> = before.iter().filter_map(slot).collect();
            let now = self.chats.iter().filter_map(slot);
            self.schedule.moved.extend(now.filter(|slot| !before.contains(slot)));
        }
        let wanted = self.client.as_ref().map(|client| client.id).or(hub.settings.last_client);
        self.client =
            self.clients.iter().find(|client| Some(client.id) == wanted).or(self.clients.first()).cloned();
        self.versions = match self.place {
            Place::Chat(id) => hub.store.versions(id).unwrap_or_default(),
            _ => Vec::new(),
        };
        let tag = self.chat().map(|chat| chat.tag.as_str()).filter(|tag| !tag.is_empty());
        self.spent = tag.and_then(|tag| hub.store.spent_on(tag).ok()).unwrap_or_default();
        if self.place == Place::Library {
            self.refresh_library(cx);
        }
        self.follow_agent(&before, cx);
        self.refresh_stage(window, cx);
        self.refresh_release(window, cx);
        let (messages, lines) = self.lines(cx);
        let said = Some((messages, lines));
        if self.said.is_none() {
            self.seen = (messages, lines);
        }
        self.seen.1 = self.seen.1.min(lines);
        if said != self.said {
            let is_at_end = self.scroll.max_offset().y + self.scroll.offset().y < px(8.0);
            if self.said.is_none() || is_at_end {
                self.scroll.scroll_to_bottom();
            }
            self.said = said;
        }
        cx.notify();
    }

    /// Плеер открывается заново, только когда сменился сам файл.
    fn refresh_stage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scene = self.scene().cloned().unwrap_or_default();
        self.slide = self.slide.min(scene.slides.len().saturating_sub(1));
        let dir = self
            .chat()
            .and_then(|chat| Some(hub(cx).store.version_dir(chat.id, chat.version?)))
            .filter(|_| scene.is_video());
        if self.track.as_ref().map(|track| &track.dir) == dir.as_ref() {
            return;
        }
        let before = self.player.take();
        let at = before.as_ref().map_or(0, |player| player.read(cx).position_ms());
        let picture = before.and_then(|player| player.read(cx).picture());
        self.track = None;
        let Some(dir) = dir else { return };
        match PlayerView::open(&dir.join("video.mp4"), picture, window, cx) {
            Ok(player) => {
                if at > 0 {
                    player.update(cx, |player, cx| player.seek(at, window, cx));
                }
                self.player = Some(player);
            }
            Err(error) => self.notice = Some(format!("Ролик не открылся: {error}")),
        }
        self.track = Some(Track::open(dir, scene));
        self.load_lengths(cx);
    }

    pub fn live(&self, cx: &Context<Self>) -> Option<lasysmm_core::agent::Live> {
        match self.place {
            Place::Chat(id) => hub(cx).agents.live(id),
            _ => None,
        }
    }

    pub fn chat(&self) -> Option<&Chat> {
        match self.place {
            Place::Chat(id) => self.chats.iter().find(|chat| chat.id == id),
            _ => None,
        }
    }

    pub fn draft(&self) -> &Draft {
        match (self.chat(), &self.client) {
            (Some(chat), _) => &chat.draft,
            (None, Some(client)) if self.place != Place::NewClient => &client.draft,
            _ => &self.fresh,
        }
    }

    pub fn fresh_key(&self) -> i64 {
        self.client.as_ref().filter(|_| self.place != Place::NewClient).map_or(0, |client| client.id)
    }

    /// Чей сейчас черновик: чата, клиента или ещё не заведённого клиента.
    pub fn draft_key(&self) -> (i64, i64) {
        match (self.place, self.fresh_key()) {
            (Place::Chat(id), _) => (id, 0),
            (_, 0) => (0, -self.attempt),
            (_, client) => (0, client),
        }
    }

    pub fn edit_draft(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Draft)) {
        self.edit_draft_of(self.place, self.fresh_key(), cx, edit);
    }

    pub fn edit_draft_of(
        &mut self,
        place: Place,
        fresh: i64,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Draft),
    ) -> bool {
        let mut is_saved = true;
        match place {
            Place::New | Place::NewClient | Place::About | Place::Library | Place::ClientSettings
                if fresh == 0 =>
            {
                edit(&mut self.fresh)
            }
            Place::New | Place::NewClient | Place::About | Place::Library | Place::ClientSettings => {
                let saved = hub(cx).store.edit_client(fresh, |client| {
                    edit(&mut client.draft);
                    Client { id: fresh, ..client.clone() }
                });
                match saved {
                    Ok(saved) => {
                        let known = self.clients.iter_mut().chain(&mut self.client);
                        known.filter(|client| client.id == fresh).for_each(|client| *client = saved.clone());
                    }
                    Err(error) => {
                        is_saved = false;
                        self.notice = Some(format!("Черновик не сохранился: {error}"));
                    }
                }
            }
            Place::Chat(id) => {
                let store = &hub(cx).store;
                if let Err(error) = store.edit_chat(id, |chat| edit(&mut chat.draft)) {
                    is_saved = false;
                    self.notice = Some(format!("Черновик не сохранился: {error}"));
                }
                if let Ok(fresh) = store.chat(id)
                    && let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == id)
                {
                    *chat = fresh;
                }
            }
        }
        cx.notify();
        is_saved
    }

    pub fn keep_text(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        if self.draft().text != text {
            self.edit_draft(cx, |draft| draft.text = text);
        }
    }

    /// Всё недописанное: метка, сообщение, документ, ширина колонок, карточка выпуска.
    fn keep_all(&mut self, cx: &mut Context<Self>) -> bool {
        if self.keep_widths.take().is_some() {
            edit_settings(cx, |_| {});
        }
        self.finish_writing(cx);
        self.save_field(cx);
        self.keep_text(cx);
        self.save_about(cx);
        let is_kept = self.keep_instructions(cx);
        self.keep_release(cx) && is_kept
    }

    /// Правка не записалась — окно остаётся. Второй раз подряд закрывается и без неё: диск мог не вернуться.
    fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.keep_all(cx) || !self.unsaved.is_empty() {
            if std::mem::replace(&mut self.is_closing, true) {
                return true;
            }
            self.close_warning =
                Some("Не всё сохранилось. Закройте окно ещё раз, чтобы выйти без последней правки".into());
        } else if self.hand.is_building() {
            if std::mem::replace(&mut self.is_closing, true) {
                return true;
            }
            self.close_warning =
                Some("Кадр ещё собирается. Закройте окно ещё раз, чтобы выйти без последней правки".into());
        } else if self.warn_of_reading() {
            // Оплаченный текст пропал бы вместе с программой.
            self.close_warning =
                Some("Запись ещё разбирается. Закройте окно ещё раз, чтобы выйти без её текста".into());
        } else {
            return true;
        }
        cx.notify();
        false
    }

    pub fn go(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        if self.keep_all(cx) {
            self.arrive(place, window, cx);
        }
    }

    /// Чужой чат закрывается вместе со сменой клиента. `false` — не ушли: продолжать для него нельзя.
    pub fn open_client(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.notice = None;
        if !self.keep_all(cx) {
            return false;
        }
        self.pick_client(id, cx);
        self.arrive(Place::New, window, cx);
        true
    }

    fn arrive(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if place == Place::NewClient || self.place == Place::NewClient {
            self.fresh = Draft::default();
            self.folder = None;
            self.attempt += 1;
            self.drop_adopted(cx);
        }
        self.close_warning = None;
        // Согласие закрыться без правки живёт не дольше предупреждения.
        self.is_closing = false;
        self.deleting = None;
        self.copied = None;
        self.is_caption_open = false;
        self.hand.let_go();
        self.trace = Trace::default();
        self.place = place;
        self.tab = Tab::Work;
        self.menu = None;
        self.player = None;
        self.track = None;
        self.pull = None;
        self.slide = 0;
        self.shown = None;
        self.under = None;
        self.open_steps.clear();
        self.open_groups.clear();
        self.said = None;
        if let Some(client_id) = self.chat().map(|chat| chat.client_id) {
            self.pick_client(client_id, cx);
        }
        self.reload(window, cx);
        self.instructions =
            (place == Place::ClientSettings).then(|| self.instructions_field(window, cx)).flatten();
        let text = self.draft().text.clone();
        self.composer.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            let end = input.text().offset_to_position(input.text().len());
            input.set_cursor_position(end, window, cx);
        });
    }

    /// От нового клиента отказались: копии его файлов больше никому не нужны.
    fn drop_adopted(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.adopted.take() else { return };
        let store = &hub(cx).store;
        let is_waiting = store.client(id).is_ok_and(|client| store.is_own_folder(&client))
            && store.chats().is_ok_and(|chats| chats.iter().all(|chat| chat.client_id != id));
        if is_waiting && let Err(error) = store.delete_client(id) {
            tracing::warn!(error = format!("{error:#}"), "клиент без сообщений");
        }
    }

    pub fn pick_client(&mut self, id: i64, cx: &mut Context<Self>) {
        self.client = self.clients.iter().find(|client| client.id == id).cloned();
        let _ = hub(cx).store.relink(id);
        if hub(cx).settings.last_client != Some(id) {
            edit_settings(cx, |settings| settings.last_client = Some(id));
        }
    }

    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Поля сообщения здесь не видно: сочетание клавиш отправило бы забытый черновик.
        if matches!(self.place, Place::Library | Place::ClientSettings) {
            return;
        }
        if matches!(self.menu, Some(Menu::Models(_))) {
            self.close_models(window, cx);
        }
        // «Да», набранное до вопроса, могло уйти, едва он появился: так быстро его не прочитать.
        let is_long = |since: Instant| since.elapsed() > Duration::from_millis(500);
        self.notice = None;
        // Агент взял бы кадр без последней правки.
        if !self.settle_hand(cx) {
            return;
        }
        self.save_field(cx);
        self.close_caption(cx);
        self.keep_release(cx);
        self.keep_text(cx);
        let mut draft = self.draft().clone();
        // Не сохранилось — в черновике прежний текст, отправлять его нельзя.
        if (draft.is_empty() && !self.is_dictating()) || self.notice.is_some() {
            return;
        }
        if self.importing.contains(&self.draft_key()) {
            self.notice = Some("Файлы ещё копируются. Отправьте, когда они появятся".into());
            return cx.notify();
        }
        if self.is_dictating() {
            self.notice = Some("Голос ещё не стал текстом. Отправьте, когда он появится в поле".into());
            return cx.notify();
        }
        if draft.text.trim().to_lowercase() == "открой настройки" {
            self.composer.update(cx, |input, cx| input.set_value("", window, cx));
            self.keep_text(cx);
            crate::settings::open(None, cx);
            return;
        }
        let hub = hub(cx).clone();
        // Забираем: тот же вопрос, заданный заново до следующего кадра, не унаследует время показа.
        let painted = self
            .painted
            .take()
            .filter(|(id, _, since)| self.place == Place::Chat(*id) && since.is_some_and(is_long));
        let sent = (|| -> anyhow::Result<i64> {
            let id = match (self.place, &self.client) {
                (Place::Chat(id), _) => id,
                (Place::New | Place::About, Some(client)) => {
                    hub.store.add_chat(client.id, ChatKind::Post, "")?
                }
                _ => {
                    let id = self.settle(&mut draft, cx)?;
                    hub.store.about_chat(id)?
                }
            };
            // Агент начинает сразу: выбор из нового чата должен лежать в нём раньше.
            if !matches!(self.place, Place::Chat(_)) {
                hub.store.edit_chat(id, |chat| chat.draft.models = draft.models)?;
            }
            let version = hub.store.chat(id)?.version;
            let message = Message::User {
                text: draft.text.trim().into(),
                marks: draft.marks,
                version,
                files: draft.files,
            };
            hub.agents.send(id, message, painted.as_ref().map(|(_, asked, _)| asked), &hub.settings)?;
            self.adopted = None;
            self.folder = None;
            Ok(id)
        })();
        match sent {
            Ok(id) => {
                if !matches!(self.place, Place::Chat(_)) {
                    self.edit_draft(cx, |draft| *draft = Draft::default());
                }
                self.composer.update(cx, |input, cx| input.set_value("", window, cx));
                self.place = Place::Chat(id);
                self.scroll.scroll_to_bottom();
                self.reload(window, cx);
                if let Some(client) = self.chat().map(|chat| chat.client_id) {
                    self.pick_client(client, cx);
                }
            }
            Err(error) => {
                self.notice = Some(format!("Не отправилось: {error}"));
                cx.notify();
            }
        }
    }

    pub fn new_folder(&self, cx: &App) -> PathBuf {
        let words = self.composer.read(cx).value();
        self.folder.clone().unwrap_or_else(|| folder_for(&hub(cx).store, &words))
    }

    /// Новый клиент получает свою папку, а с ним в неё ложатся уже приложенные файлы.
    fn settle(&mut self, draft: &mut Draft, cx: &Context<Self>) -> anyhow::Result<i64> {
        let store = &hub(cx).store;
        let folder = self.new_folder(cx);
        let id = add_client(store, &draft.text, &folder)?;
        // Сообщение может не уйти: со второго раза клиент тот же.
        self.folder = Some(folder);
        if let Some(waiting) = self.adopted.filter(|waiting| *waiting != id) {
            draft.files = hand_over(store, waiting, id, &draft.files)?;
            self.fresh.files = draft.files.clone();
        }
        self.adopted = Some(id);
        Ok(id)
    }

    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if !self.settle_hand(cx) {
            return;
        }
        let hub = hub(cx).clone();
        if let Place::Chat(id) = self.place
            && let Err(error) = hub.agents.start(id, &hub.settings)
        {
            self.notice = Some(error.to_string());
        }
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Place::Chat(id) = self.place {
            hub(cx).agents.stop(id);
            self.trace.stop();
        }
    }

    pub fn choose(&mut self, message: usize, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        let Place::Chat(id) = self.place else { return };
        if self.chat().is_some_and(|chat| chat.busy) {
            self.notice = Some("Агент ещё собирает. Выберите заход, когда он закончит".into());
            cx.notify();
            return;
        }
        if !self.settle_hand(cx) {
            return;
        }
        if let Err(error) = choose_idea(&hub(cx).store, id, message, index) {
            self.notice = Some(format!("Заход не открылся: {error}"));
        }
        cx.notify();
    }

    pub fn take_reference(
        &mut self,
        message: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        let Place::Chat(id) = self.place else { return };
        if !self.settle_hand(cx) {
            return;
        }
        let hub = hub(cx).clone();
        let taken = hub.store.edit_chat(id, |chat| match chat.messages.get_mut(message) {
            Some(Message::References { items, chosen }) => {
                let trick = items.get(index)?.trick.clone();
                if !search::names_any_site(&trick) {
                    *chosen = Some(index);
                }
                Some(trick)
            }
            _ => None,
        });
        if let Ok(Some(trick)) = taken {
            if self.hides_site(&trick) {
                return cx.notify();
            }
            let text = format!("Берём приём «{trick}»");
            let said = Message::User { text, marks: Vec::new(), version: None, files: Vec::new() };
            if let Err(error) = hub.agents.send_auto(id, said, &hub.settings) {
                self.notice = Some(error.to_string());
            }
        }
        cx.notify();
    }

    pub fn answer(&mut self, message: usize, is_accepted: bool, cx: &mut Context<Self>) {
        let Place::Chat(id) = self.place else { return };
        if let Err(error) = answer_proposal(&hub(cx).store, id, message, is_accepted) {
            self.notice = Some(format!("Документ не сохранился: {error}"));
        }
        cx.notify();
    }

    /// Карточку написала модель или чужая папка, а нажатая она станет словами человека, и сайту из неё агент поверит.
    fn hides_site(&mut self, card: &str) -> bool {
        let hides = search::names_any_site(card);
        if hides {
            self.notice =
                Some("В этой карточке есть адрес сайта. Если он нужен, напишите его в чат сами".into());
        }
        hides
    }

    pub fn swap_section(&mut self, nth: usize, cx: &mut Context<Self>) {
        let Place::Chat(id) = self.place else { return };
        self.save_about(cx);
        if let Err(error) = swap_section(&hub(cx).store, id, nth) {
            self.notice = Some(format!("Документ не сохранился: {error}"));
        }
        cx.notify();
    }

    pub fn take_topic(&mut self, title: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.hides_site(&title) {
            return cx.notify();
        }
        // Тема встаёт на место набранного, а отправить её сейчас нельзя.
        if self.is_dictating() {
            self.notice = Some("Голос ещё не стал текстом. Выберите тему, когда он появится в поле".into());
            return cx.notify();
        }
        self.drop_topic(&title, false, cx);
        // Набранное не пропадает: тема дописывается, а отправляет человек.
        let typed = self.composer.read(cx).value().trim().to_string();
        let is_empty = typed.is_empty();
        let text = if is_empty { title } else { format!("{typed} {title}") };
        self.composer.update(cx, |input, cx| input.set_value(text, window, cx));
        if is_empty {
            let title = self.composer.read(cx).value().trim().to_string();
            self.send(window, cx);
            // Тему придумала модель: это не слова человека.
            if let Place::Chat(id) = self.place {
                let _ = hub(cx).store.edit_chat(id, |chat| {
                    let is_topic =
                        |message: &&Message| matches!(message, Message::User { text, .. } if *text == title);
                    let sent = chat.messages.iter().rev().find(is_topic).cloned();
                    chat.auto.extend(sent);
                });
            }
        } else {
            self.keep_text(cx);
        }
    }

    pub fn drop_topic(&mut self, title: &str, is_rejected: bool, cx: &mut Context<Self>) {
        let Some(id) = self.client.as_ref().map(|client| client.id) else { return };
        let _ = hub(cx).store.edit_client(id, |client| {
            client.topics.retain(|topic| topic.title != title);
            if is_rejected {
                client.rejected_topics.push(title.into());
            }
        });
    }

    /// Загружает из папки документ, чаты и версии. Сам агент ничего не начинает.
    pub fn open_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        match open_folder(&hub(cx).store, &folder) {
            Ok((id, is_new)) => {
                if self.open_client(id, window, cx) && is_new {
                    self.go(Place::About, window, cx);
                }
            }
            Err(error) => {
                self.menu = None;
                self.notice = Some(format!("Папка не открылась: {error:#}"));
            }
        }
        cx.notify();
    }

    pub fn is_starting(&self) -> bool {
        self.clients.is_empty() || self.place == Place::NewClient
    }

    /// Новая папка ждёт первого сообщения, знакомая открывается сразу.
    fn choose_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        match hub(cx).store.look_at_folder(&folder) {
            Ok((folder, true)) => return self.open_folder(folder, window, cx),
            Ok((folder, false)) => self.folder = Some(folder),
            Err(error) => self.notice = Some(format!("Папка не подошла: {error:#}")),
        }
        cx.notify();
    }

    pub fn ask_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Оставшись на кнопке, Enter открыл бы выбор ещё раз вместо отправки.
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        self.pick_folder(DROP_FOLDER, window, cx, Self::choose_folder);
    }

    pub fn ask_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder(DROP_FOLDER, window, cx, Self::open_folder);
    }

    /// Папку клиента перенесли: человек показывает новое место.
    pub fn ask_moved(&mut self, client_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let otherwise = "Окно выбора папки не открылось. Верните папку клиента на прежнее место";
        self.pick_folder(otherwise, window, cx, move |view, folder, _, cx| {
            view.notice = hub(cx)
                .store
                .move_folder(client_id, &folder)
                .err()
                .map(|error| format!("Папка не подошла: {error:#}"));
            cx.notify();
        });
    }

    fn pick_folder(
        &mut self,
        otherwise: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let asked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Открыть".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let _ = match asked.await {
                Ok(Ok(Some(mut paths))) => view.update_in(cx, |view, window, cx| {
                    if let Some(folder) = paths.pop() {
                        then(view, folder, window, cx);
                    }
                }),
                Ok(Err(error)) => view.update(cx, |view, cx| view.no_dialog(&error, otherwise, cx)),
                _ => Ok(()),
            };
        })
        .detach();
    }

    pub fn attach(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if let [folder] = &paths[..]
            && folder.is_dir()
        {
            let folder = folder.clone();
            return if self.is_starting() {
                self.choose_folder(folder, window, cx)
            } else {
                self.open_folder(folder, window, cx)
            };
        }
        // На настройках клиента поля сообщения нет: файл остался бы в черновике незамеченным.
        if self.place == Place::ClientSettings {
            return;
        }
        let store = hub(cx).store.clone();
        let is_new = self.place == Place::NewClient || self.client.is_none();
        let client = match (&self.client, self.adopted) {
            (_, Some(id)) if is_new => Ok(id),
            (Some(client), _) if !is_new => Ok(client.id),
            _ => store.add_client("Новый клиент").map(|client| client.id),
        };
        let client = match client {
            Ok(id) => {
                if is_new {
                    self.adopted = Some(id);
                    self.place = Place::NewClient;
                }
                id
            }
            Err(error) => {
                self.notice = Some(error.to_string());
                return;
            }
        };
        let (place, fresh, attempt) = (self.place, self.fresh_key(), self.attempt);
        let key = self.draft_key();
        if place != Place::Library {
            self.importing.push(key);
        }
        cx.spawn_in(window, async move |view, cx| {
            let copied = cx
                .background_spawn(async move {
                    paths
                        .iter()
                        .map(|path| {
                            // Библиотека узнаёт файлы по имени: неизвестное имя в ней потерялось бы.
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            let unfit = || {
                                anyhow::anyhow!(
                                    "«{name}» не подойдёт: нужны снимки, видео, музыка или документы (PDF, Word, текст, CSV)"
                                )
                            };
                            let Some(what) = kind(&path.to_string_lossy()) else { return Err(unfit()) };
                            let is_document = what == lasysmm_core::library::Kind::Document;
                            if is_document && path.metadata()?.len() > lasysmm_core::documents::MAX_BYTES {
                                return Err(anyhow::anyhow!("«{name}» слишком большой: документы до 40 МБ"));
                            }
                            if is_document || render::open(path).is_ok() {
                                return store.import_file(client, path);
                            }
                            let Ok(info) = media::probe(path) else { return Err(unfit()) };
                            if info.width == 0 {
                                return store.import_sound(client, path);
                            }
                            let name = store.import_file(client, path)?;
                            if let Err(error) = make_poster(&store, client, &name) {
                                tracing::warn!(error = format!("{error:#}"), name, "миниатюра");
                            }
                            Ok(name)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if let Some(at) = view.importing.iter().position(|other| *other == key) {
                    view.importing.swap_remove(at);
                }
                if fresh == 0 && attempt != view.attempt {
                    return;
                }
                let mut names = Vec::new();
                view.notice = None;
                for result in copied {
                    match result {
                        Ok(name) => names.push(name),
                        Err(error) => view.notice = Some(error.to_string()),
                    }
                }
                if place == Place::Library {
                    view.refresh_library(cx);
                    return cx.notify();
                }
                view.edit_draft_of(place, fresh, cx, |draft| draft.files.extend(names));
            });
        })
        .detach();
    }

    pub fn ask_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        let asked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Добавить".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let _ = match asked.await {
                Ok(Ok(Some(paths))) => view.update_in(cx, |view, window, cx| view.attach(paths, window, cx)),
                Ok(Err(error)) => view.update(cx, |view, cx| {
                    let client = view.client.as_ref().filter(|_| view.place != Place::NewClient);
                    let otherwise = if client.is_some_and(|client| !client.folder.is_dir()) {
                        "Окно выбора файлов не открылось, и папки клиента нет на месте. Верните её, потом перетащите файлы мышью в это окно"
                    } else {
                        "Окно выбора файлов не открылось. Перетащите файлы мышью в это окно"
                    };
                    view.no_dialog(&error, otherwise, cx);
                }),
                _ => Ok(()),
            };
        })
        .detach();
    }

    /// Причина от системы приходит по-английски: она идёт в журнал, человек видит, что сделать вместо окна.
    pub fn no_dialog(&mut self, error: &anyhow::Error, otherwise: impl Into<String>, cx: &mut Context<Self>) {
        tracing::warn!(error = format!("{error:#}"), "системное окно не открылось");
        self.notice = Some(otherwise.into());
        cx.notify();
    }

    pub fn set_version(&mut self, n: u32, cx: &mut Context<Self>) {
        if !self.settle_hand(cx) {
            return;
        }
        self.save_field(cx);
        if !self.keep_release(cx) {
            return;
        }
        if let Place::Chat(id) = self.place {
            let _ = hub(cx).store.open_version(id, n);
        }
        self.hand.let_go();
        self.menu = None;
        self.is_caption_open = false;
        cx.notify();
    }

    pub fn remove_mark(&mut self, index: usize, cx: &mut Context<Self>) {
        self.field = None;
        self.edit_draft(cx, |draft| {
            if index < draft.marks.len() {
                draft.marks.remove(index);
            }
        });
    }

    pub fn put_mark(&mut self, index: Option<usize>, mark: Mark, cx: &mut Context<Self>) {
        self.edit_draft(cx, |draft| match index.and_then(|index| draft.marks.get_mut(index)) {
            Some(old) => *old = mark,
            None => draft.marks.push(mark),
        });
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.menu, Some(Menu::Models(_))) {
            return self.close_models(window, cx);
        }
        if self.is_recording() {
            return self.cancel_voice(cx);
        }
        if self.menu.take().is_none() && self.hand_dismiss(window, cx) {
        } else if self.field.take().is_some() || self.close_caption(cx) {
            self.composer.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub fn delete(&mut self, doomed: Doomed, window: &mut Window, cx: &mut Context<Self>) {
        let hub = hub(cx).clone();
        let is_here = |chat: &Chat| match doomed {
            Doomed::Chat(id) => chat.id == id,
            Doomed::Client(id) => chat.client_id == id,
        };
        self.deleting = None;
        self.menu = None;
        let doomed_chats: Vec<Chat> =
            hub.store.chats().unwrap_or_default().into_iter().filter(|chat| is_here(chat)).collect();
        if let Err(error) = Store::may_delete(&doomed_chats) {
            self.notice = Some(format!("Не удалилось: {error}"));
            cx.notify();
            return;
        }
        if self.chat().is_some_and(is_here) {
            self.go(Place::New, window, cx);
        }
        for chat in doomed_chats.iter().filter(|chat| chat.busy) {
            hub.agents.stop(chat.id);
        }
        let deleted = match doomed {
            Doomed::Chat(id) => hub.store.delete_chat(id),
            Doomed::Client(id) => hub.store.delete_client(id),
        };
        match deleted {
            Ok(()) => {
                let client = match doomed {
                    Doomed::Client(id) => Some((0, id)),
                    Doomed::Chat(_) => None,
                };
                self.forget_voice(|key| {
                    Some(key) == client || doomed_chats.iter().any(|chat| key == (chat.id, 0))
                });
                self.schedule.reply = None;
                if let Doomed::Client(id) = doomed {
                    self.schedule.only = self.schedule.only.filter(|only| *only != id);
                }
                if doomed == Doomed::Client(self.client.as_ref().map_or(0, |client| client.id)) {
                    self.client = None;
                    self.release = None;
                    self.about_edit = None;
                    self.notice = None;
                    self.arrive(Place::New, window, cx);
                }
            }
            Err(error) => self.notice = Some(format!("Не удалилось: {error}")),
        }
        self.reload(window, cx);
    }

    fn bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        let is_split = self.tab == Tab::Work && self.is_split();
        let tab = |tab: Tab, id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            ui::segment(id, label, self.tab == tab, cx)
                .w(px(if tab == Tab::Work { WORK } else { SCHEDULE }))
                .px_0()
                .bg(gpui::transparent_black())
                .shadow_none()
                .on_click(cx.listener(move |view, _, window, cx| view.show_tab(tab, window, cx)))
        };
        let tabs = ui::segments(cx)
            .relative()
            .occlude()
            .child(plate(self.tab == Tab::Schedule, cx))
            .child(tab(Tab::Work, "tab-work", "Работа", cx))
            .child(tab(Tab::Schedule, "tab-schedule", "Расписание", cx).when(self.has_trouble(), |tab| {
                let dot = div().absolute().top(px(5.0)).right(px(8.0)).size(px(6.0));
                tab.child(dot.rounded_full().bg(c.bad))
            }));
        // Слева от вкладок; на Mac там ещё кнопки окна.
        let taken = if cfg!(target_os = "macos") { 232.0 } else { 140.0 };
        let room = (f32::from(window.viewport_size().width) / 2.0 - taken).max(120.0);
        let back = |cx: &mut Context<Self>| {
            ui::icon_button("back", "chevron-left", "Назад", cx)
                .on_click(cx.listener(|view, _, window, cx| view.go(Place::New, window, cx)))
        };
        let head = self.client.as_ref().filter(|_| is_split).map(|client| {
            let store = &hub(cx).store;
            let avatar = ui::avatar(client, store, 22.0);
            let title = self.chat().map(|chat| chat.name().to_owned()).unwrap_or_default();
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .max_w(px(room))
                .occlude()
                .child(back(cx))
                .child(avatar)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(ui::text(client.name.clone())),
                )
                .child(div().min_w_0().truncate().text_color(c.dim).child(ui::text(title)))
                .children(self.price(false, cx))
        });
        let is_adding = self.tab == Tab::Work && self.place == Place::NewClient && !self.clients.is_empty();
        let leave = is_adding.then(|| {
            div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(back(cx))
        });
        // У чата без поста шапки слева нет: цена встаёт справа, у настроек.
        let is_bare = self.tab == Tab::Work && !is_split;
        let price = is_bare.then(|| self.price(true, cx)).flatten();
        let settings = self.welcome.is_none().then(|| {
            div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(
                ui::icon_button("settings", "settings", "Настройки", cx)
                    .on_click(|_, _, cx| crate::settings::open(None, cx)),
            )
        });

        div()
            .relative()
            .flex_none()
            .child(
                TitleBar::new()
                    .h(px(BAR))
                    .when(cfg!(target_os = "macos"), |bar| bar.pl(px(92.0)))
                    .bg(c.bar)
                    .border_color(c.line)
                    .text_size(px(13.0))
                    .text_color(c.ink)
                    .on_close_window(cx.listener(|view, _, window, cx| {
                        if view.may_close(cx) {
                            window.remove_window();
                        }
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pr(px(12.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .children(head)
                            .children(leave)
                            .child(div().flex_1())
                            .children(price)
                            .children(settings),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(BAR))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(self.welcome.is_none().then_some(tabs)),
            )
    }

    /// Сколько стоил открытый чат; по нажатию — из чего сложилось.
    fn price(&self, is_right: bool, cx: &mut Context<Self>) -> Option<Div> {
        let (total, kinds) = spend::by_kind(&self.spent);
        if total.count == 0 || self.chat().is_none() {
            return None;
        }
        let c = colors(cx);
        let is_open = self.menu == Some(Menu::Price);
        let chip = ui::quiet("price", total.money(), cx)
            .h(px(26.0))
            .px(px(8.0))
            .font_weight(FontWeight::NORMAL)
            .text_color(c.dim)
            .when(is_open, |chip| chip.bg(c.hover))
            .on_click(cx.listener(|view, _, _, cx| {
                view.menu = (view.menu != Some(Menu::Price)).then_some(Menu::Price);
                cx.notify();
            }));
        let row = |name: &'static str, note: String, money: String| {
            div()
                .id(name)
                .px(px(10.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(ui::text(name))
                .child(div().flex_1().text_color(c.dim).children((!note.is_empty()).then(|| ui::text(note))))
                .child(ui::text(money))
        };
        let list = is_open.then(|| {
            let rows = kinds.into_iter().map(|(kind, sum)| {
                // Штуки важны там, где платят за каждую.
                let is_counted = matches!(kind, Kind::Images | Kind::Video | Kind::Music);
                let note = if is_counted { spend::requests(sum.count) } else { String::new() };
                row(kind.title(), note, sum.money())
            });
            let menu = ui::menu(cx)
                .absolute()
                .top(px(34.0))
                .w(px(280.0))
                .when(is_right, |menu| menu.right_0())
                .when(!is_right, |menu| menu.left_0())
                .text_size(px(13.0))
                .font_weight(FontWeight::NORMAL)
                .children(rows)
                .child(
                    row("Весь чат", String::new(), total.money())
                        .border_t_1()
                        .border_color(c.line)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .when(total.unknown > 0, |menu| {
                    let left = format!("Без цены: {}", spend::requests(total.unknown));
                    menu.child(div().px(px(10.0)).py(px(4.0)).text_color(c.dim).child(ui::text(left)))
                })
                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    view.menu = None;
                    cx.notify();
                }));
            deferred(menu).with_priority(1)
        });
        Some(div().relative().flex_none().occlude().child(chip).children(list))
    }

    pub fn is_split(&self) -> bool {
        self.chat().is_some_and(|chat| chat.version.is_some() || chat.kind == ChatKind::About)
    }

    pub fn page(&self) -> Page {
        if self.tab == Tab::Schedule {
            Page::Schedule
        } else if self.is_split() {
            Page::Split
        } else {
            Page::List
        }
    }

    fn lines(&self, cx: &Context<Self>) -> (usize, usize) {
        let messages = self.chat().map_or(0, |chat| chat.messages.len());
        (messages, self.live(cx).map_or(0, |live| live.lines.len()))
    }

    /// Следующая страница проявится, приходя со сдвига `shift`.
    pub fn turn(&mut self, shift: f32, cx: &Context<Self>) {
        self.page = self.page();
        self.turns += 1;
        self.shift = shift;
        self.under = None;
        self.seen = self.lines(cx);
        self.schedule.moved.clear();
    }

    /// Узкая часть страницы проявляется на месте, фон под ней стоит. Выделение текста из части не выходит.
    pub fn steady(&self, id: &'static str, back: Hsla, part: impl IntoElement) -> AnyElement {
        let back = div().flex_none().h_full().bg(back);
        let back = if self.turns == 0 {
            back.child(part)
        } else {
            back.child(ui::appear((id, self.turns), 180, (0.0, 0.0), div().h_full().child(part)))
        };
        back.contain_text_selection(id).into_any_element()
    }

    /// Широкая часть проявляется, приходя со сдвига.
    pub fn arriving(&self, id: &'static str, shift: f32, back: Hsla, part: impl IntoElement) -> AnyElement {
        let back = div().flex_1().min_w_0().h_full().flex().overflow_hidden().bg(back);
        let back = if self.turns == 0 {
            back.child(part)
        } else {
            let part = div().flex_1().min_w_0().h_full().flex().child(part);
            back.child(ui::appear((id, self.turns), 180, (shift, 0.0), part))
        };
        back.contain_text_selection(id).into_any_element()
    }

    /// Календарю остаётся не меньше 800 пикселей: в узких днях обрезается «Подобрать тему».
    pub fn side_width(&self, window: &Window, cx: &App) -> f32 {
        let is_schedule = self.tab == Tab::Schedule;
        let widest = if is_schedule { (room(window) - 800.0).clamp(180.0, 360.0) } else { 360.0 };
        hub(cx).settings.side_width.unwrap_or(232.0).clamp(180.0, widest)
    }

    /// Посту всегда остаётся не меньше 600 пикселей.
    pub fn chat_width(&self, window: &Window, cx: &App) -> f32 {
        hub(cx).settings.chat_width.unwrap_or(440.0).clamp(360.0, (room(window) - 600.0).max(360.0))
    }

    fn pull_edge(&mut self, event: &DragMoveEvent<Edge>, window: &mut Window, cx: &mut Context<Self>) {
        let width = Some(f32::from(event.event.position.x - event.bounds.left()));
        match *event.drag(cx) {
            Edge::Side => {
                cx.global_mut::<Hub>().settings.side_width = width;
                let width = self.side_width(window, cx);
                cx.global_mut::<Hub>().settings.side_width = Some(width);
            }
            Edge::Chat => {
                cx.global_mut::<Hub>().settings.chat_width = width;
                let width = self.chat_width(window, cx);
                cx.global_mut::<Hub>().settings.chat_width = Some(width);
            }
        }
        self.keep_widths = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            cx.update(|cx| edit_settings(cx, |_| {}));
        }));
        cx.notify();
    }

    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        if let Some(welcome) = &self.welcome {
            return div().flex_1().min_h_0().child(welcome.clone()).into_any_element();
        }
        let page = self.page();
        if page != self.page {
            let shift = match (self.page, page) {
                (_, Page::Split) => 24.0,
                (Page::Split, _) => -24.0,
                _ => 0.0,
            };
            self.turn(shift, cx);
        }
        if page == Page::Schedule {
            return self.schedule_page(window, cx);
        }
        let row = div().flex_1().min_h_0().flex();
        if self.is_split() {
            let is_about = self.chat().is_some_and(|chat| chat.kind == ChatKind::About);
            let right = if is_about {
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.about_doc(true, cx))
                    .into_any_element()
            } else {
                self.editor(window, cx)
            };
            let chat = self.narrow_chat(window, cx);
            return row
                .child(self.steady("chat", c.paper, chat))
                .child(self.arriving("right", self.shift, if is_about { c.paper } else { c.stage }, right))
                .into_any_element();
        }
        if self.is_starting() {
            let start = self.start_page(cx);
            return row.child(self.arriving("start", self.shift, c.paper, start)).into_any_element();
        }
        let side = self.sidebar(window, cx);
        let main = match self.place {
            Place::New | Place::NewClient => self.new_chat(cx),
            Place::About => self.about_page(cx),
            Place::Library => self.library_page(window, cx),
            Place::ClientSettings => self.client_settings_page(cx),
            Place::Chat(_) => self.wide_chat(cx),
        };
        row.child(self.steady("side", c.side, side))
            .child(self.arriving("main", self.shift, c.paper, main))
            .into_any_element()
    }
}

pub fn room(window: &Window) -> f32 {
    let shadow = window_paddings(window);
    f32::from(window.viewport_size().width - shadow.left - shadow.right)
}

const WORK: f32 = 82.0;
const SCHEDULE: f32 = 114.0;

/// Белая плашка под выбранной вкладкой. Пружина без отскока: с полпути поворачивает плавно.
fn plate(is_schedule: bool, cx: &App) -> impl IntoElement {
    let glide = SpringAnimation::new(SpringConfig::new(2200.0, 94.0, 1.0)).to(is_schedule);
    div().absolute().top(px(2.0)).h(px(26.0)).rounded(px(6.0)).bg(colors(cx).segment).shadow_xs().with_spring(
        "plate",
        glide,
        |plate, at| plate.left(px(at.interpolate(2.0, 2.0 + WORK))).w(px(at.interpolate(WORK, SCHEDULE))),
    )
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let hint = self.hint();
        if std::mem::replace(&mut self.hint, hint) != hint {
            self.composer.update(cx, |input, cx| input.set_placeholder(hint, window, cx));
        }
        self.composer_shown.set(false);
        let before = self.painted.take();
        let body = self.body(window, cx);
        if let (Some((id, asked, since)), Some(before)) = (&mut *self.painted.borrow_mut(), before)
            && (*id, &*asked) == (before.0, &before.1)
        {
            *since = before.2;
        }
        self.watch_voice(window, cx);
        div()
            .id("workspace")
            .key_context("Workspace")
            .track_focus(&self.focus)
            .capture_action(ui::copy_selected)
            .map(|page| self.hand_keys(page, cx))
            .size_full()
            .flex()
            .flex_col()
            .bg(c.paper)
            .text_color(c.ink)
            .text_size(px(14.0))
            .line_height(px(20.0))
            .font_family(theme::FONT)
            .when(self.welcome.is_none(), |page| {
                page.on_action(cx.listener(|_, _: &OpenSettings, _, cx| crate::settings::open(None, cx)))
                    .on_action(cx.listener(|view, _: &NewChat, window, cx| {
                        view.go(Place::New, window, cx);
                    }))
                    .on_action(cx.listener(|view, _: &SendAll, window, cx| view.send(window, cx)))
                    .on_action(cx.listener(|view, _: &Escape, window, cx| view.escape(window, cx)))
                    .on_action(cx.listener(|view, _: &TogglePlay, window, cx| {
                        if let Some(player) = &view.player {
                            player.update(cx, |player, cx| player.toggle(window, cx));
                        }
                    }))
                    .on_drag_move(cx.listener(Self::pull_edge))
                    .on_drop(cx.listener(|view, paths: &ExternalPaths, window, cx| {
                        view.attach(paths.paths().to_vec(), window, cx);
                    }))
            })
            .child(self.bar(window, cx).contain_text_selection("bar"))
            .children(self.close_warning.clone().map(|warning| {
                div()
                    .flex_none()
                    .px(px(16.0))
                    .py(px(8.0))
                    .bg(c.bad_soft)
                    .text_color(c.bad)
                    .child(ui::text(warning))
            }))
            .child(body)
            .child(ui::selection_guard(&self.focus))
    }
}
