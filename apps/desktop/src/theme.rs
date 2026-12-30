use gpui::{App, Global, Hsla, WindowAppearance, rgb};
use gpui_component::{Theme, ThemeMode};
use lasysmm_core::settings;

pub const FONT: &str = "Inter";

#[derive(Clone, Copy)]
pub struct Palette {
    pub ink: Hsla,
    pub dim: Hsla,
    pub line: Hsla,
    pub border: Hsla,
    pub paper: Hsla,
    pub bar: Hsla,
    pub side: Hsla,
    pub stage: Hsla,
    pub bubble: Hsla,
    pub picked: Hsla,
    pub hover: Hsla,
    pub track: Hsla,
    pub segment: Hsla,
    pub bad: Hsla,
    pub bad_soft: Hsla,
    pub ok: Hsla,
    pub is_dark: bool,
}

impl Global for Palette {}

pub fn mark() -> Hsla {
    rgb(0xffe14a).into()
}

pub fn mark_line() -> Hsla {
    rgb(0xa88d00).into()
}

pub fn mark_ink() -> Hsla {
    rgb(0x1c1e20).into()
}

fn light() -> Palette {
    let c = |hex| rgb(hex).into();
    Palette {
        ink: c(0x1c1e20),
        dim: c(0x5b6166),
        line: c(0xdfe2e4),
        border: c(0xc9ced1),
        paper: c(0xffffff),
        bar: c(0xf7f8f8),
        side: c(0xeff1f2),
        stage: c(0xf1f3f4),
        bubble: c(0xe9ecee),
        picked: c(0xdadee0),
        hover: c(0xe5e8ea),
        track: c(0xe2e6e8),
        segment: c(0xffffff),
        bad: c(0xa8231b),
        bad_soft: c(0xfbeeec),
        ok: c(0x1d6b41),
        is_dark: false,
    }
}

fn dark() -> Palette {
    let c = |hex| rgb(hex).into();
    Palette {
        ink: c(0xeceeef),
        dim: c(0xa3aaaf),
        line: c(0x34383b),
        border: c(0x474c50),
        paper: c(0x1a1c1e),
        bar: c(0x232628),
        side: c(0x202325),
        stage: c(0x131516),
        bubble: c(0x2d3134),
        picked: c(0x383d40),
        hover: c(0x2b2f32),
        track: c(0x2d3134),
        segment: c(0x4b5155),
        bad: c(0xff9188),
        bad_soft: c(0x3b2523),
        ok: c(0x70ca98),
        is_dark: true,
    }
}

pub fn colors(cx: &App) -> Palette {
    *cx.global::<Palette>()
}

/// Цвет клиента для текста: в тёмной теме осветлён, чтобы читался.
pub fn client(color: u32, cx: &App) -> Hsla {
    let base: Hsla = rgb(color).into();
    if colors(cx).is_dark { Hsla { l: 0.7, ..base } } else { base }
}

pub fn apply(choice: settings::Theme, system: WindowAppearance, cx: &mut App) {
    let is_dark = match choice {
        settings::Theme::Light => false,
        settings::Theme::Dark => true,
        settings::Theme::System => {
            matches!(system, WindowAppearance::Dark | WindowAppearance::VibrantDark)
        }
    };
    let palette = if is_dark { dark() } else { light() };
    cx.set_global(palette);
    Theme::change(if is_dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    let theme = Theme::global_mut(cx);
    theme.font_family = FONT.into();
    theme.font_size = gpui::px(14.0);
    theme.focus_ring = false;
    theme.background = palette.paper;
    theme.foreground = palette.ink;
    theme.muted_foreground = palette.dim;
    theme.border = palette.line;
    theme.caret = palette.ink;
    theme.title_bar = palette.bar;
    theme.title_bar_border = palette.line;
    let selection = if is_dark { rgb(0x3d5a78) } else { rgb(0xbcd6f0) }.into();
    theme.selection = selection;
    // Текст агента рисует gpui-base, а у неё своя копия цветов.
    gpui_base::Theme::global_mut(cx).tokens.colors.selection = selection;
    cx.refresh_windows();
}
