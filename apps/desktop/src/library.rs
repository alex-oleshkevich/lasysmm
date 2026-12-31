use std::collections::HashMap;
use std::time::SystemTime;

use gpui::{
    AnyElement, Context, Div, Entity, Pixels, SharedString, Stateful, Subscription, Task, Window, div,
    prelude::*, px, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use lasysmm_core::library::{Asset, Kind, assets, is_match, make_poster};

use crate::app::{self, Place, Workspace};
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

const EDGE: f32 = 28.0;
const GAP: f32 = 12.0;

pub struct Library {
    search: Entity<InputState>,
    kind: Option<Kind>,
    assets: Vec<Asset>,
    /// В том порядке, в каком выбирали: так они и лягут в пост.
    picked: Vec<String>,
    /// Что сейчас на экране: миниатюры этих файлов готовятся первыми.
    seen: Vec<String>,
    /// Готовые миниатюры и время файла, с которого они сняты.
    ready: HashMap<String, SystemTime>,
    client: i64,
    is_read: bool,
    is_stale: bool,
    scan: Option<Task<()>>,
    _posters: Task<()>,
    _listen: Subscription,
}

impl Library {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Найти: синий шарф, горы, гитара"));
        let listen = cx.subscribe(&search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            search,
            kind: None,
            assets: Vec::new(),
            picked: Vec::new(),
            seen: Vec::new(),
            ready: HashMap::new(),
            client: 0,
            is_read: false,
            is_stale: false,
            scan: None,
            _posters: Task::ready(()),
            _listen: listen,
        }
    }
}

impl Workspace {
    pub fn open_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.library.picked.clear();
        self.library.kind = None;
        self.library.search.update(cx, |input, cx| input.set_value("", window, cx));
        self.go(Place::Library, window, cx);
    }

    pub fn refresh_library(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.client.as_ref().map(|client| client.id) else { return };
        let library = &mut self.library;
        if library.client != id {
            library.client = id;
            library.is_read = false;
            library.is_stale = false;
            library.scan = None;
            library.assets.clear();
            library.picked.clear();
            library.ready.clear();
            library._posters = Task::ready(());
        }
        if library.scan.is_some() {
            library.is_stale = true;
            return;
        }
        let store = hub(cx).store.clone();
        library.scan = Some(cx.spawn(async move |view, cx| {
            loop {
                let from = store.clone();
                let found = cx.background_spawn(async move { assets(&from, id) }).await;
                let again = view.update(cx, |view, cx| {
                    view.show_assets(id, found, cx);
                    let again = std::mem::take(&mut view.library.is_stale);
                    if !again {
                        view.library.scan = None;
                    }
                    again
                });
                if !matches!(again, Ok(true)) {
                    return;
                }
            }
        }));
    }

    fn show_assets(&mut self, id: i64, found: Vec<Asset>, cx: &mut Context<Self>) {
        self.library.is_read = true;
        cx.notify();
        if found == self.library.assets {
            return;
        }
        self.library.picked.retain(|name| found.iter().any(|asset| asset.name == *name));
        let ready = &self.library.ready;
        let mut waiting: Vec<(String, SystemTime)> = found
            .iter()
            .filter(|asset| {
                matches!(asset.kind, Kind::Picture | Kind::Video)
                    && ready.get(&asset.name) != Some(&asset.modified)
            })
            .map(|asset| (asset.name.clone(), asset.modified))
            .collect();
        self.library.assets = found;
        let store = hub(cx).store.clone();
        self.library._posters = cx.spawn(async move |view, cx| {
            while !waiting.is_empty() {
                let sorted = view.update(cx, |view, _| {
                    waiting.sort_by_key(|(name, _)| !view.library.seen.contains(name));
                });
                if sorted.is_err() {
                    return;
                }
                let part: Vec<_> = waiting.drain(..waiting.len().min(8)).collect();
                let from = store.clone();
                let made = cx.background_spawn(async move {
                    let mut made = Vec::new();
                    for (name, modified) in part {
                        match make_poster(&from, id, &name) {
                            Ok(()) => made.push((name, modified)),
                            Err(error) => {
                                tracing::warn!(error = format!("{error:#}"), name, "миниатюра");
                            }
                        }
                    }
                    made
                });
                let made = made.await;
                let shown = view.update(cx, |view, cx| {
                    view.library.ready.extend(made);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        });
    }

    fn make_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.library.picked.clone();
        self.go(Place::New, window, cx);
        if self.place != Place::New {
            return;
        }
        self.library.picked.clear();
        self.edit_draft(cx, |draft| {
            draft.files.retain(|name| !picked.contains(name));
            draft.files.extend(picked);
        });
        self.composer.update(cx, |input, cx| input.focus(window, cx));
    }

    pub fn library_page(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let page =
            div().flex_1().min_w_0().h_full().flex().flex_col().children(self.notice.clone().map(|notice| {
                div().flex_none().px(px(EDGE + 4.0)).pt(px(20.0)).text_color(c.bad).child(ui::text(notice))
            }));
        let note = |text: &'static str| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(div().max_w(px(420.0)).text_color(c.dim).child(ui::text(text)))
        };
        if !self.library.is_read {
            return page.into_any_element();
        }
        if self.library.assets.is_empty() {
            return page
                .child(note("Здесь появится всё, что сделает агент, и файлы, которые вы приложите в чат"))
                .into_any_element();
        }
        let query = self.library.search.read(cx).value();
        let shown: Vec<Asset> = self
            .library
            .assets
            .iter()
            .filter(|asset| self.library.kind.is_none_or(|kind| kind == asset.kind))
            .filter(|asset| is_match(&query, &asset.name, &asset.about))
            .cloned()
            .collect();
        let kind = |id: &'static str, label: &'static str, kind: Option<Kind>, cx: &mut Context<Self>| {
            ui::segment(id, label, self.library.kind == kind, cx).on_click(cx.listener(
                move |view, _, _, cx| {
                    view.library.kind = kind;
                    cx.notify();
                },
            ))
        };
        let head =
            div()
                .flex_none()
                .px(px(EDGE + 4.0))
                .pt(px(20.0))
                .pb(px(14.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.0))
                .child(div().flex_1().min_w_0().max_w(px(420.0)).child(
                    Input::new(&self.library.search).aria_label("Поиск по библиотеке").cleanable(true),
                ))
                .child(
                    ui::segments(cx)
                        .flex_none()
                        .child(kind("library-all", "Все", None, cx))
                        .child(kind("library-pictures", "Картинки", Some(Kind::Picture), cx))
                        .child(kind("library-videos", "Видео", Some(Kind::Video), cx))
                        .child(kind("library-sounds", "Музыка", Some(Kind::Sound), cx))
                        .child(kind("library-documents", "Документы", Some(Kind::Document), cx)),
                );
        let grid = if shown.is_empty() {
            note("Ничего не нашлось").into_any_element()
        } else {
            self.grid(shown, window, cx)
        };
        let count = self.library.picked.len();
        let bar = (count > 0).then(|| {
            div()
                .flex_none()
                .h(px(60.0))
                .px(px(EDGE + 4.0))
                .border_t_1()
                .border_color(c.line)
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().child(ui::text(format!("Выбрано {count}"))))
                .child(ui::quiet("library-drop", "Снять выбор", cx).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.library.picked.clear();
                        cx.notify();
                    },
                )))
                .child(
                    ui::primary("library-post", "Сделать пост", cx)
                        .on_click(cx.listener(|view, _, window, cx| view.make_post(window, cx))),
                )
        });
        page.child(head).child(grid).children(bar).into_any_element()
    }

    fn grid(&self, shown: Vec<Asset>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let room = app::room(window) - self.side_width(window, cx) - (EDGE + 4.0) * 2.0;
        let columns = ((room + GAP) / (180.0 + GAP)).floor().max(1.0);
        let size = px(((room + GAP) / columns - GAP).floor());
        let columns = columns as usize;
        uniform_list(
            "library",
            shown.len().div_ceil(columns),
            cx.processor(move |view, rows: std::ops::Range<usize>, _, cx| {
                let seen = shown.iter().skip(rows.start * columns).take(rows.len() * columns);
                view.library.seen = seen.map(|asset| asset.name.clone()).collect();
                rows.map(|row| {
                    let row = shown.iter().skip(row * columns).take(columns);
                    let cards: Vec<_> = row.map(|asset| view.card(asset, size, cx)).collect();
                    div().px(px(EDGE + 4.0)).pt(px(5.0)).pb(px(12.0)).flex().gap(px(GAP)).children(cards)
                })
                .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn card(&self, asset: &Asset, size: Pixels, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = colors(cx);
        let client_id = self.client.as_ref().map_or(0, |client| client.id);
        let poster = hub(cx).store.poster(client_id, &asset.name);
        let place = self.library.picked.iter().position(|name| *name == asset.name);
        let is_picked = place.is_some();
        let picture = div().size_full().rounded(px(7.0)).bg(c.track).map(|frame| match asset.kind {
            Kind::Sound => frame.flex().items_center().justify_center().child(ui::icon("music", 44.0, c.ink)),
            Kind::Document => {
                frame.flex().items_center().justify_center().child(ui::icon("file", 44.0, c.ink))
            }
            _ if self.library.ready.get(&asset.name) == Some(&asset.modified) => {
                frame.child(ui::photo(poster).size_full().rounded(px(7.0)))
            }
            _ => frame,
        });
        let play = (asset.kind == Kind::Video).then(|| {
            div()
                .absolute()
                .left(px(8.0))
                .bottom(px(8.0))
                .size(px(26.0))
                .rounded_full()
                .bg(gpui::rgba(0x000000a6))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon("play", 14.0, gpui::white()))
        });
        let check = place.map(|place| {
            div()
                .absolute()
                .right(px(8.0))
                .top(px(8.0))
                .size(px(24.0))
                .rounded_full()
                .bg(c.ink)
                .text_color(c.paper)
                .text_size(px(12.0))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::text((place + 1).to_string()))
        });
        let ring = div()
            .absolute()
            .inset(px(-4.0))
            .rounded(px(10.0))
            .border_2()
            .border_color(if is_picked { c.ink } else { gpui::transparent_black() })
            .hover(|style| style.border_color(if is_picked { c.ink } else { c.border }));
        let path = std::path::Path::new(&asset.name);
        // Документы различают по расширению: значок у всех один.
        let file = if asset.kind == Kind::Document { path.file_name() } else { path.file_stem() };
        let file = file.unwrap_or_default().to_string_lossy();
        let label = if asset.about.is_empty() { file.into_owned() } else { asset.about.clone() };
        let name = asset.name.clone();
        div()
            .id(SharedString::from(format!("asset-{name}")))
            .w(size)
            .flex_none()
            .cursor_pointer()
            .child(div().relative().size(size).child(picture).children(play).children(check).child(ring))
            .child(div().mt(px(7.0)).truncate().text_size(px(13.0)).text_color(c.dim).child(ui::text(label)))
            .on_click(cx.listener(move |view, _, _, cx| {
                let picked = &mut view.library.picked;
                match picked.iter().position(|other| *other == name) {
                    Some(i) => _ = picked.remove(i),
                    None => picked.push(name.clone()),
                }
                cx.notify();
            }))
    }
}
