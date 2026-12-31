use std::borrow::Cow;

use anyhow::Result;
use gpui::{App, AssetSource, SharedString};
use lasysmm_core::render::FONT_FILES;

pub struct Assets;

pub const KNIT: &str = "welcome/knit.svg";

macro_rules! icons {
    ($($name:literal),+ $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[$((
            concat!("icons/", $name, ".svg"),
            include_bytes!(concat!("../assets/icons/", $name, ".svg")),
        )),+];
    };
}

icons!(
    "arrow-up",
    "bookmark",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "chevron-up",
    "close",
    "comment",
    "cursor",
    "cursor-line",
    "dots",
    "download",
    "file",
    "grid",
    "heart",
    "mic",
    "music",
    "pause",
    "pencil",
    "plane",
    "play",
    "plus",
    "redo",
    "search",
    "settings",
    "shimmer",
    "spinner",
    "spinner-track",
    "stop",
    "trash",
    "undo",
    "warning",
    "window-close",
    "window-maximize",
    "window-minimize",
    "window-restore",
);

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == KNIT {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/welcome/knit.svg"))));
        }
        let icon = ICONS.iter().find(|(name, _)| *name == path);
        Ok(icon.map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}

pub fn load_fonts(cx: &App) -> Result<()> {
    cx.text_system().add_fonts(FONT_FILES.into_iter().map(Cow::Borrowed).collect())
}
