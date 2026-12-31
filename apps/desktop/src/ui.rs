use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{Animation, AnimationElement, AnimationExt, accesskit::Role};
use gpui::{
    App, Asset, Bounds, ClipboardItem, Div, Element, ElementId, FocusHandle, FontWeight, GlobalElementId,
    HighlightStyle, Hitbox, HitboxBehavior, Hsla, ImageCacheError, ImageSource, ImgResourceLoader,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    Pixels, Point, RenderImage, SharedString, Stateful, StyledText, Subscription, Svg, TimedTransformation,
    Transformation, Window, canvas, deferred, div, ease_out_quint, fill, img, point, prelude::*, px, svg,
};
use gpui_base::{TextSelection, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};
use gpui_component::ActiveTheme;
use gpui_component::input::Copy;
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

/// Надпись, которую можно выделить мышью. Строка прямо в `child` не выделяется.
///
/// Одинаковые надписи из одной строки кода различает `id` родителя: без него выделится только последняя.
#[track_caller]
pub fn text(text: impl Into<SharedString>) -> Words {
    let text = text.into();
    let place = ElementId::CodeLocation(*std::panic::Location::caller());
    Words {
        id: ElementId::NamedChild(Arc::new(place), text.clone()),
        styled: StyledText::new(text.clone()),
        text,
    }
}

/// `SelectableText` из gpui-base не выделяет обрезанный текст, поэтому элемент свой.
pub struct Words {
    id: ElementId,
    text: SharedString,
    styled: StyledText,
}

#[derive(Clone)]
pub struct Selected {
    handle: TextSelectionHandle,
    copied: Rc<RefCell<String>>,
    _refresh: Rc<Subscription>,
}

impl Words {
    /// Для надписи, которая меняется на глазах: с новым текстом выделение не сбросится.
    pub fn named(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub fn highlights(mut self, ranges: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>) -> Self {
        self.styled = self.styled.with_highlights(ranges);
        self
    }
}

impl Element for Words {
    type RequestLayoutState = Selected;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Selected) {
        let selected = window.with_element_state(
            id.expect("у надписи есть id"),
            |kept: Option<Selected>, window| {
                let selected = kept.unwrap_or_else(|| {
                    let handle = TextSelectionHandle::new("", cx);
                    let copied = Rc::new(RefCell::new(String::new()));
                    let source = copied.clone();
                    handle.copy_with(move |_| source.borrow().clone(), cx);
                    let refresh = Rc::new(handle.refresh_window_on_change(window, cx));
                    Selected { handle, copied, _refresh: refresh }
                });
                (selected.clone(), selected)
            },
        );
        let (layout, ()) = self.styled.request_layout(id, inspector, window, cx);
        (layout, selected)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Selected,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.styled.prepaint(id, inspector, bounds, &mut (), window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        selected: &mut Selected,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let handle = &selected.handle;
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_text_bounds(vec![bounds])
            .with_rendered_element(handle, window, cx)
            .in_paint_order();
        handle.register(registration, window, cx);

        let layout = self.styled.layout().clone();
        // У обрезанной надписи на экране другая строка: начало и многоточие.
        let shown = SharedString::from(layout.text());
        let seen = shown.strip_suffix('…').filter(|_| shown != self.text).map(str::len);
        let shown = if seen.is_some() { shown } else { self.text.clone() };
        let run = TextSelectionRun::new(shown.clone(), layout.clone(), bounds);
        let projection = handle.update_runs(&[run], cx);
        let range = projection.ranges().iter().flatten().next().cloned();
        *selected.copied.borrow_mut() = match (&range, seen) {
            // Выделили до многоточия — человеку нужен и скрытый хвост.
            (Some(range), Some(seen)) if range.end > seen => {
                self.text.get(range.start.min(seen)..).unwrap_or_default().to_owned()
            }
            (Some(range), _) => shown.get(range.clone()).unwrap_or_default().to_owned(),
            (None, _) => String::new(),
        };
        if let Some(range) = range
            && let (Some(from), Some(to)) =
                (layout.position_for_index(range.start), layout.position_for_index(range.end))
        {
            let color = cx.theme().selection;
            for part in selected_parts(from, to, bounds, layout.line_height()) {
                window.paint_quad(fill(part, color));
            }
        }
        self.styled.paint(id, inspector, bounds, &mut (), &mut (), window, cx);
    }
}

fn selected_parts(
    from: Point<Pixels>,
    to: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line: Pixels,
) -> Vec<Bounds<Pixels>> {
    if from.y == to.y {
        return vec![Bounds::from_corners(from, point(to.x, to.y + line))];
    }
    vec![
        Bounds::from_corners(from, point(bounds.right(), from.y + line)),
        Bounds::from_corners(point(bounds.left(), from.y + line), point(bounds.right(), to.y)),
        Bounds::from_corners(point(bounds.left(), to.y), point(to.x, to.y + line)),
    ]
}

thread_local! {
    /// Где нажали, как далеко оттуда уходила мышь и выделяла ли она при этом текст.
    static PRESSED: Cell<(Point<Pixels>, f64, bool)> =
        const { Cell::new((Point { x: Pixels::ZERO, y: Pixels::ZERO }, 0.0, false)) };
}

fn is_typing(window: &Window) -> bool {
    window.context_stack().iter().any(|context| context.contains("Input"))
}

/// Библиотека копирует выделенное без пробелов по краям, здесь — ровно то, что выделили.
///
/// Вешается через `capture_action`: иначе ответ агента скопирует себя раньше.
pub fn copy_selected(_: &Copy, window: &mut Window, cx: &mut App) {
    if is_typing(window) {
        return;
    }
    let text = TextSelection::selected_text(window, cx);
    // Абзац ответа добавляет в конец перевод строки, которого никто не выделял.
    let text = text.trim_matches('\n');
    if text.is_empty() {
        return;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    cx.stop_propagation();
}

/// GPUI считает нажатием и протяжку, начатую и законченную на одной кнопке: выделение её текста нажало бы её.
///
/// Рисуется последним в окне, поэтому узнаёт об отпускании мыши раньше кнопок.
/// `page` забирает фокус у поля ввода, иначе Ctrl+C скопировал бы текст поля, а не выделенную надпись.
pub fn selection_guard(page: &FocusHandle) -> impl IntoElement {
    let page = page.clone();
    let guard = canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            window.on_mouse_event(|event: &MouseDownEvent, phase, _, _| {
                if phase.capture() {
                    PRESSED.set((event.position, 0.0, false));
                }
            });
            window.on_mouse_event(|event: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() && event.pressed_button == Some(MouseButton::Left) {
                    let (from, far, selected) = PRESSED.get();
                    let far = far.max((event.position - from).magnitude());
                    PRESSED.set((from, far, selected || TextSelection::has_selection(window, cx)));
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if !phase.bubble() || event.button != MouseButton::Left || cx.has_active_drag() {
                    return;
                }
                let (from, far, selected) = PRESSED.get();
                let moved = far.max((event.position - from).magnitude());
                if moved > 4.0 && (selected || TextSelection::has_selection(window, cx)) {
                    cx.stop_propagation();
                } else if moved > 0.0
                    && event.click_count == 1
                    && !event.modifiers.shift
                    && !TextSelection::selected_text(window, cx).is_empty()
                {
                    // Рука дрогнула на кнопке: это нажатие, а не выделение буквы.
                    TextSelection::clear(window, cx);
                }
                if is_typing(window) && !TextSelection::selected_text(window, cx).is_empty() {
                    window.focus(&page, cx);
                }
            });
        },
    );
    deferred(guard.absolute().size_0()).with_priority(usize::MAX)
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
        .child(text(label))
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
        .child(text(label))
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
        .child(text(label))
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
        .child(div().min_w_0().truncate().child(text(label)))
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
        .child(text(label))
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

/// Разметка читает пару долларов как формулу, а это цены. В коде и голом адресе черта осталась бы видна.
fn escape_dollars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut in_code, mut in_url) = (false, false);
    for (at, c) in text.char_indices() {
        in_code ^= c == '`';
        let rest = &text[at..];
        in_url |= (rest.starts_with("http://") || rest.starts_with("https://")) && !out.ends_with("](");
        in_url &= !c.is_whitespace();
        if c == '$' && !in_code && !in_url && !out.ends_with('\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Текст пишет модель: картинка из сети ушла бы запросом без спроса, а ссылка на файл запустила бы его.
pub fn markdown(id: impl Into<ElementId>, text: impl Into<SharedString>) -> TextView {
    let is_web = |url: &str| {
        let url = url.to_ascii_lowercase();
        url.starts_with("https://") || url.starts_with("http://")
    };
    let text: SharedString = text.into();
    TextView::markdown(id, escape_dollars(&text))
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
    // Документ по значку не узнать, поэтому под значком стоит его имя.
    if kind(name) == Some(Kind::Document) {
        let file = Path::new(name).file_name().unwrap_or_default().to_string_lossy().into_owned();
        return Some(
            tile.bg(c.track)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .px(px(4.0))
                .child(icon("file", size * 0.35, c.ink))
                .child(div().w_full().truncate().text_size(px(10.0)).text_color(c.dim).child(text(file))),
        );
    }
    Some(match picture {
        Some(picture) => tile.child(photo(picture).size_full().rounded(px(6.0))),
        None => {
            tile.bg(c.track).flex().items_center().justify_center().child(icon("music", size * 0.4, c.ink))
        }
    })
}

/// Отправленная метка: белая, пока место прежнее, и жёлтая с галочкой, когда оно изменилось.
pub fn sent_pin(n: usize, is_done: bool) -> Div {
    let pin = pin(n).border_color(theme::mark_edge());
    if !is_done {
        return pin.bg(gpui::white());
    }
    let tick = div()
        .absolute()
        .top(px(-7.0))
        .right(px(-7.0))
        .size(px(16.0))
        .rounded_full()
        .bg(theme::mark_ink())
        .flex()
        .items_center()
        .justify_center()
        .child(icon("check", 12.0, theme::mark()));
    pin.relative().child(tick)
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
