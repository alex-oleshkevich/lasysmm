mod about;
mod app;
mod assets;
mod chat;
mod client_settings;
mod editor;
mod hand;
mod hub;
mod library;
mod models;
mod motion;
mod player;
mod providers;
mod release;
mod schedule;
mod settings;
mod sidebar;
mod theme;
mod timeline;
mod trace;
mod ui;
mod voice;

use std::sync::Arc;

use anyhow::Result;
use gpui::{
    App, AppContext, Bounds, KeyBinding, Menu, MenuItem, OsAction, WindowBounds, WindowDecorations,
    WindowOptions, px, size,
};
use gpui_component::input::{Copy, Cut, Paste, SelectAll};
use gpui_component::{Root, TitleBar};
use lasysmm_core::acp;
use lasysmm_core::agent::Agents;
use lasysmm_core::planner::Planner;
use lasysmm_core::release::Releases;
use lasysmm_core::settings::Settings;
use lasysmm_core::store::Store;
use tracing_subscriber::EnvFilter;

use crate::app::Workspace;
use crate::hub::{Hub, hub};

macro_rules! chord {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}

fn main() {
    if std::env::args_os()
        .next()
        .as_deref()
        .and_then(|path| std::path::Path::new(path).file_name())
        .is_some_and(|name| name == acp::BROWSER_PROGRAM)
    {
        std::process::exit(i32::from(acp::forward_agent_browser().is_err()));
    }
    if std::env::args().nth(1).is_some_and(|argument| argument == acp::SANDBOX_ARGUMENT) {
        if acp::run_isolated_agent().is_err() {
            std::process::exit(1);
        }
        return;
    }
    // До всего остального: в stdout идёт только протокол инструментов.
    if std::env::args().nth(1).is_some_and(|argument| argument == acp::TOOLS_ARGUMENT) {
        if let Err(error) = acp::run_tools_bridge() {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return;
    }
    if lasysmm_core::documents::serve() {
        return;
    }
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    gpui_platform::application().with_assets(assets::Assets).run(|cx| {
        if let Err(error) = start(cx) {
            tracing::error!(error = format!("{error:#}"), "приложение не запустилось");
            let _ = notify_rust::Notification::new().appname("lasysmm").summary(&error.to_string()).show();
            cx.quit();
        }
    });

    // libEGL падает в своём обработчике выхода, когда окна уже нет.
    #[cfg(target_os = "linux")]
    _exit(0);
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    safe fn _exit(status: i32) -> !;
}

fn start(cx: &mut App) -> Result<()> {
    let store = Arc::new(Store::open(Store::default_root())?);
    let settings = Settings::load(store.root());
    let choice = settings.theme;
    let releases = Releases::new(store.clone());
    cx.set_global(Hub {
        agents: Agents::new(store.clone(), release::notify_updated),
        planner: Planner::new(store.clone(), releases.clone()),
        releases,
        store,
        settings,
    });
    cx.set_global(providers::Providers::default());
    providers::ask_chosen(cx);
    cx.on_app_quit(|_| {
        acp::stop_sign_ins();
        async {}
    })
    .detach();
    assets::load_fonts(cx)?;
    gpui_component::init(cx);
    theme::apply(choice, cx.window_appearance(), cx);
    motion::follow_system(cx);
    cx.bind_keys([
        KeyBinding::new(chord!(","), app::OpenSettings, None),
        KeyBinding::new(chord!("n"), app::NewChat, None),
        KeyBinding::new(chord!("enter"), app::SendAll, None),
        KeyBinding::new("escape", app::Escape, None),
        KeyBinding::new(chord!("w"), app::CloseSettings, None),
        KeyBinding::new("space", app::TogglePlay, Some("Workspace && !Input")),
    ]);
    let on_frame = Some("Workspace && !Input");
    cx.bind_keys([
        KeyBinding::new("left", hand::Left, on_frame),
        KeyBinding::new("right", hand::Right, on_frame),
        KeyBinding::new("up", hand::Up, on_frame),
        KeyBinding::new("down", hand::Down, on_frame),
        KeyBinding::new("shift-left", hand::FarLeft, on_frame),
        KeyBinding::new("shift-right", hand::FarRight, on_frame),
        KeyBinding::new("shift-up", hand::FarUp, on_frame),
        KeyBinding::new("shift-down", hand::FarDown, on_frame),
        KeyBinding::new("delete", hand::Remove, on_frame),
        KeyBinding::new("backspace", hand::Remove, on_frame),
        KeyBinding::new(chord!("d"), hand::Double, on_frame),
        KeyBinding::new(chord!("z"), hand::Undo, on_frame),
        KeyBinding::new(chord!("shift-z"), hand::Redo, on_frame),
        KeyBinding::new("t", hand::NewText, on_frame),
        KeyBinding::new("s", hand::Split, on_frame),
        KeyBinding::new("m", hand::MarkIt, on_frame),
        KeyBinding::new("enter", hand::Write, on_frame),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([KeyBinding::new("cmd-q", app::Quit, None)]);
        // Системное окно выбора папки вставляет по Cmd+V только через это меню.
        cx.set_menus([
            Menu::new("lasysmm").items([MenuItem::action("Завершить lasysmm", app::Quit)]),
            Menu::new("Правка").items([
                MenuItem::os_action("Вырезать", Cut, OsAction::Cut),
                MenuItem::os_action("Скопировать", Copy, OsAction::Copy),
                MenuItem::os_action("Вставить", Paste, OsAction::Paste),
                MenuItem::os_action("Выбрать все", SelectAll, OsAction::SelectAll),
            ]),
        ]);
    }

    let bounds = Bounds::centered(None, size(px(1376.0), px(840.0)), cx);
    let options = WindowOptions {
        titlebar: Some(app::titlebar(app::BAR)),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(1040.0), px(640.0))),
        app_id: Some("lasysmm".into()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    let opening = cx.open_window(options, |window, cx| {
        window.set_window_title("lasysmm");
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        cx.new(|cx| Root::new(workspace, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            tracing::error!(error = format!("{error:#}"), "окно не открылось");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
    let shared = hub(cx).clone();
    shared.agents.prepare_topics(&shared.settings);
    // Приложение могут не закрывать неделями, а темы меняются каждый день.
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(std::time::Duration::from_secs(1800)).await;
            cx.update(|cx| {
                let hub = hub(cx).clone();
                hub.agents.prepare_topics(&hub.settings);
            });
        }
    })
    .detach();
    // Память разбирает чаты, когда в них затихли.
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(std::time::Duration::from_secs(10)).await;
            cx.update(|cx| {
                let hub = hub(cx).clone();
                hub.agents.notice(&hub.settings);
            });
        }
    })
    .detach();
    release::keep_syncing(cx);
    settings::fill_models(cx);
    let no_answerer = shared.settings.agent.is_none() && shared.settings.acp.is_none();
    if no_answerer && !shared.store.clients()?.is_empty() {
        settings::open(None, cx);
    }
    cx.activate(true);
    Ok(())
}
