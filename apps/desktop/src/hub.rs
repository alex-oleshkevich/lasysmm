use std::sync::Arc;

use gpui::{App, Global};
use lasysmm_core::agent::Agents;
use lasysmm_core::planner::Planner;
use lasysmm_core::release::Releases;
use lasysmm_core::settings::Settings;
use lasysmm_core::store::Store;

use crate::theme;

/// Общее для всех окон.
#[derive(Clone)]
pub struct Hub {
    pub store: Arc<Store>,
    pub agents: Arc<Agents>,
    pub releases: Arc<Releases>,
    pub planner: Arc<Planner>,
    pub settings: Settings,
}

impl Global for Hub {}

pub fn hub(cx: &App) -> &Hub {
    cx.global::<Hub>()
}

pub fn edit_settings(cx: &mut App, edit: impl FnOnce(&mut Settings)) {
    let shared = cx.global_mut::<Hub>();
    edit(&mut shared.settings);
    if let Err(error) = shared.settings.save(shared.store.root()) {
        tracing::warn!(error = format!("{error:#}"), "настройки не записались");
    }
    let choice = shared.settings.theme;
    theme::apply(choice, cx.window_appearance(), cx);
    hub(cx).store.touch();
}
