use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{Animation, AnimationElement, AnimationExt, accesskit::Role};
use gpui::{
    App, Asset, Div, ElementId, FontWeight, Hsla, ImageCacheError, ImageSource, ImgResourceLoader, ObjectFit,
    Pixels, RenderImage, SharedString, Stateful, Svg, TimedTransformation, Transformation, Window, div,
    ease_out_quint, img, prelude::*, px, svg,
};
use gpui_component::text::TextView;
use gpui_component::tooltip::Tooltip;
use lasysmm_core::library::{Kind, kind};
use lasysmm_core::model::Client;
use lasysmm_core::store::Store;

use crate::theme::{self, colors};

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg().path(SharedString::from(format!("icons/{name}.svg"))).size(px(size)).flex_none().text_color(color)
}

pub fn spinner(size: f32, cx: &App) -> Svg {
    // Обычная анимация перерисовывала бы всё окно на каждом кадре.
    let turn = TimedTransformation::rotation(Duration::from_millis(900), Transformation::default());
    icon("spinner", size, colors(cx).ink).with_timed_transformation(turn)
}

/// Проявляется, приходя со сдвига `from`. Место занимает сразу, соседи не двигаются.
pub fn appear(id: impl Into<ElementId>, ms: u64, from: (f32, f32), body: Div) -> AnimationElement<Div> {
    body.relative().with_animation(
        id,
        Animation::new(Duration::from_millis(ms)).with_easing(ease_out_quint()),
        move |body, done| {
            let rest = 1.0 - done;
            body.opacity(done).left(px(from.0 * rest)).top(px(from.1 * rest))
        },
    )
}

fn base(id: impl Into<ElementId>, label: &SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .cursor_pointer()
}

/// Чёрная кнопка главного действия: на экране она одна.
pub fn primary(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let label = label.into();
    let c = colors(cx);
    base(id, &label)
        .h(px(34.0))
        .px(px(15.0))
        .rounded(px(8.0))
        .bg(c.ink)
        .text_color(c.paper)
        .font_weight(FontWeight::MEDIUM)
        .hover(|style| style.opacity(0.88))
        .focus_visible(|style| style.border_2().border_color(c.dim))
        .child(label)
}

pub fn outlined(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let label = label.into();
    let c = colors(cx);
    base(id, &label)
        .h(px(34.0))
        .px(px(14.0))
        .gap(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(c.border)
        .bg(c.paper)
        .font_weight(FontWeight::MEDIUM)
        .hover(|style| style.bg(c.stage))
        .focus_visible(|style| style.border_color(c.ink))
        .child(label)
}

pub fn quiet(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let label = label.into();
    let c = colors(cx);
    base(id, &label)
        .h(px(30.0))
        .px(px(10.0))
        .rounded(px(7.0))
        .font_weight(FontWeight::MEDIUM)
        .hover(|style| style.bg(c.hover))
        .focus_visible(|style| style.bg(c.hover))
        .child(label)
}

pub fn icon_button(
    id: impl Into<ElementId>,
    name: &str,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let c = colors(cx);
    base(id, &label.into())
        .size(px(28.0))
        .rounded(px(7.0))
        .hover(|style| style.bg(c.hover))
        .focus_visible(|style| style.bg(c.hover))
        .child(icon(name, 18.0, c.ink))
}

/// Кнопка-значок в рамке, в высоту с соседними кнопками.
pub fn square_button(
    id: impl Into<ElementId>,
    name: &str,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let label = label.into();
    let c = colors(cx);
    base(id, &label)
        .size(px(34.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(c.border)
        .bg(c.paper)
        .hover(|style| style.bg(c.stage))
        .focus_visible(|style| style.border_color(c.ink))
        .child(icon(name, 18.0, c.ink))
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
}

pub fn round_button(
    id: impl Into<ElementId>,
    name: &str,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let c = colors(cx);
    base(id, &label.into())
        .size(px(32.0))
        .rounded_full()
        .border_1()
        .border_color(c.border)
        .bg(c.paper)
        .hover(|style| style.bg(c.stage))
        .focus_visible(|style| style.border_color(c.ink))
        .child(icon(name, 18.0, c.ink))
}

pub fn stop_button(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let c = colors(cx);
    base(id, &label.into())
        .size(px(32.0))
        .rounded_full()
        .bg(c.bad)
        .hover(|style| style.opacity(0.88))
        .focus_visible(|style| style.border_2().border_color(c.ink))
        .child(icon("stop", 18.0, c.paper))
}

/// Название выбранного: в тесноте обрезается, а не вытесняет соседей.
pub fn picker(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    is_open: bool,
    cx: &App,
) -> Stateful<Div> {
    let label = label.into();
    let c = colors(cx);
    base(id, &label)
        .flex_initial()
        .min_w_0()
        .h(px(32.0))
        .pl(px(10.0))
        .pr(px(6.0))
        .gap(px(4.0))
        .rounded(px(8.0))
        .text_size(px(13.0))
        .when(is_open, |button| button.bg(c.bubble))
        .hover(|style| style.bg(c.hover))
        .focus_visible(|style| style.bg(c.hover))
        .child(div().min_w_0().truncate().child(label))
        .child(icon("chevron-down", 16.0, c.ink))
}

pub fn segments(cx: &App) -> Div {
    div().flex().p(px(2.0)).rounded(px(8.0)).bg(colors(cx).track)
}

pub fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    is_on: bool,
    cx: &App,
) -> Stateful<Div> {
    let label = label.into();
    let c = colors(cx);
    base(id, &label)
        .role(Role::Tab)
        .aria_selected(is_on)
        .relative()
        .h(px(26.0))
        .px(px(18.0))
        .rounded(px(6.0))
        .text_size(px(13.0))
        .when(is_on, |tab| tab.bg(c.segment).font_weight(FontWeight::SEMIBOLD).shadow_xs())
        .child(label)
}

pub fn menu(cx: &App) -> Div {
    let c = colors(cx);
    div()
        .occlude()
        .p(px(5.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(c.line)
        .bg(c.paper)
        .shadow_md()
        .flex()
        .flex_col()
}

pub fn menu_item(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let c = colors(cx);
    base(id, &label.into())
        .role(Role::MenuItem)
        .justify_start()
        .gap(px(10.0))
        .px(px(10.0))
        .py(px(7.0))
        .rounded(px(6.0))
        .hover(|style| style.bg(c.stage))
        .focus_visible(|style| style.bg(c.stage))
}

pub fn avatar(client: &Client, store: &Store, size: f32) -> Div {
    let picture = client.avatar.as_ref().and_then(|name| store.file(client.id, name).ok());
    let letter: String = client.name.chars().next().into_iter().flat_map(char::to_uppercase).collect();
    div().size(px(size)).flex_none().rounded_full().overflow_hidden().map(|circle| match picture {
        Some(path) => circle.child(photo(path).size_full().rounded_full()),
        None => circle
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgb(client.color))
            .text_color(gpui::white())
            .text_size(px(size * 0.45))
            .font_weight(FontWeight::SEMIBOLD)
            .child(letter),
    })
}

pub struct Picture;

impl Asset for Picture {
    type Source = (PathBuf, Option<(SystemTime, u64)>);
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load((path, _): Self::Source, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        ImgResourceLoader::load(path.into(), cx)
    }
}

/// GPUI помнит картинку по одному пути. На место удалённого поста ложится новый, и превью показало бы прежний кадр.
pub fn read(path: &Path, window: &mut Window, cx: &mut App) -> Option<<Picture as Asset>::Output> {
    let state = path.metadata().and_then(|info| Ok((info.modified()?, info.len()))).ok();
    window.use_asset::<Picture>(&(path.to_owned(), state), cx)
}

pub fn file(path: PathBuf) -> ImageSource {
    ImageSource::from(move |window: &mut Window, cx: &mut App| read(&path, window, cx))
}

/// Текст пишет модель: картинка из сети ушла бы запросом без спроса, а ссылка на файл запустила бы его.
pub fn markdown(id: impl Into<ElementId>, text: impl Into<SharedString>) -> TextView {
    let is_web = |url: &str| {
        let url = url.to_ascii_lowercase();
        url.starts_with("https://") || url.starts_with("http://")
    };
    TextView::markdown(id, text)
        .image_source(|_| ImageSource::from(PathBuf::new()))
        .link(move |link, _| is_web(&link.url).then(|| link.clone()))
        .selectable(true)
}

pub fn photo(path: PathBuf) -> gpui::Img {
    // Раскладка держит высоту не меньше «ширина / пропорции». Размеры здесь всегда заданы, пропорции не нужны.
    img(file(path)).object_fit(ObjectFit::Cover).aspect_ratio(1000.0)
}

/// Миниатюра первого кадра версии.
pub fn cover(dir: &Path) -> Option<PathBuf> {
    ["s1.jpg", "cover.jpg"].map(|name| dir.join(name)).into_iter().find(|path| path.is_file())
}

/// Файл из материалов: у ролика — его кадр, у звука — значок.
pub fn tile(client_id: i64, name: &str, size: f32, store: &Store, cx: &App) -> Option<Div> {
    let path = store.file(client_id, name).ok()?;
    let poster = store.poster(client_id, name);
    let modified = |path: &Path| path.metadata().and_then(|info| info.modified()).ok();
    let picture = if kind(name) == Some(Kind::Picture) && modified(&poster) != modified(&path) {
        Some(path)
    } else {
        poster.is_file().then_some(poster)
    };
    let c = colors(cx);
    let tile = div().size(px(size)).flex_none().rounded(px(6.0)).overflow_hidden();
    Some(match picture {
        Some(picture) => tile.child(photo(picture).size_full().rounded(px(6.0))),
        None => {
            tile.bg(c.track).flex().items_center().justify_center().child(icon("music", size * 0.4, c.ink))
        }
    })
}

/// Жёлтая капля с номером: остриё внизу слева показывает на место.
pub fn pin(n: usize) -> Div {
    let size: Pixels = px(28.0);
    div()
        .size(size)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(size / 2.0)
        .rounded_bl(px(4.0))
        .border_2()
        .border_color(gpui::white())
        .bg(theme::mark())
        .text_color(theme::mark_ink())
        .text_size(px(13.0))
        .font_weight(FontWeight::BOLD)
        .shadow_sm()
        .child(n.to_string())
}
