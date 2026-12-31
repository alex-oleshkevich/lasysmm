use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, App, BorderStyle, Bounds, Context, Div, FontWeight, Hsla, Pixels, Point,
    TextAlign, TextRun, TimedTransformation, Transformation, TransformationMatrix, Window, canvas, div,
    ease_in_out, font, point, prelude::*, px, quad, rgb, size,
};
use lasysmm_core::agent::{Live, Reel, Touch};
use lasysmm_core::cut;
use lasysmm_core::diff::{self, Change, Place as Part};
use lasysmm_core::model::{Chat, Mark, Message, Part as Words, Scene};
use lasysmm_core::texts::OFFLINE;

use crate::app::Workspace;
use crate::hub::hub;
use crate::theme::FONT;
use crate::timeline::ROWS;
use crate::ui;

/// Столько миллисекунд курсор показывает одно отличие новой версии.
const STEP: f32 = 600.0;
/// То же на дорожках, пока ролик ещё собирается.
const MOVE: f32 = 900.0;
/// Столько в конце подсвечено всё изменённое.
const SHOW: f32 = 1600.0;
const FADE: f32 = 400.0;
/// Больше отличий по одному не показать: они загораются сразу.
const MANY: usize = 3;
/// Столько курсор стоит у каждой метки.
const LOOK: u128 = 1100;
const WROTE: Duration = Duration::from_millis(2500);

pub fn lilac() -> Hsla {
    rgb(0xb79cff).into()
}

fn ink() -> Hsla {
    rgb(0x161617).into()
}

/// Место, которое само запоминает, где его нарисовали.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Spot {
    Words(Words),
    Slide(usize),
    Clip(usize),
    Line(usize),
}

#[derive(Clone, Copy)]
enum At {
    Frame,
    /// Доли кадра: слева, сверху, ширина, высота.
    Share(f32, f32, f32, f32),
    Spot(Spot),
    /// Дорожка и отрезок на ней в долях ширины.
    Row(usize, f32, f32),
}

struct Ring {
    from: Option<At>,
    to: Option<At>,
    /// Сколько пройдено от прежнего места к новому.
    grow: f32,
    /// Место само едет по дорожке, и рамка держится за него.
    is_riding: bool,
    alpha: f32,
}

#[derive(Clone, Copy)]
enum Aim {
    At(At),
    Ring(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Usual,
    Pale,
    Bad,
}

struct Pointer {
    /// Меняется, когда курсор должен перейти на другое место.
    key: usize,
    aim: Aim,
    label: String,
    tone: Tone,
    alpha: f32,
}

#[derive(Clone)]
pub struct Pin {
    pub n: usize,
    pub mark: Mark,
    pub is_done: bool,
    pub alpha: f32,
}

/// Что из работы агента видно на посте прямо сейчас.
#[derive(Default)]
struct View {
    rings: Vec<Ring>,
    pointer: Option<Pointer>,
    pins: Vec<Pin>,
    is_shimmering: bool,
    is_moving: bool,
}

struct Glide {
    key: usize,
    from: Point<Pixels>,
    at: Point<Pixels>,
    since: Instant,
}

/// Новая версия, отличия которой ещё показываются.
struct Replay {
    n: u32,
    since: Instant,
    old: Scene,
    words: [(Words, String); 2],
    changes: Vec<Change>,
    /// Номер метки, она сама и изменилось ли её место.
    marks: Vec<(usize, Mark, bool)>,
    /// Перестановку уже видели на дорожках, пока ролик собирался.
    was_shown: bool,
    /// Агент закончил ту работу: следующая просьба уже не об этих метках.
    is_answered: bool,
}

/// Ролик, который агент собирает: новый порядок виден до конца сборки.
struct Plan {
    from: u32,
    since: Instant,
    /// Что агент собирает: по нему видно, что сборка уже другая.
    target: Arc<Scene>,
    old: Scene,
    scene: Scene,
    pairs: Vec<Option<usize>>,
    changes: Vec<Change>,
}

#[derive(Default)]
pub struct Trace {
    replay: Option<Replay>,
    plan: Option<Plan>,
    view: Rc<View>,
    spots: Rc<RefCell<HashMap<Spot, Bounds<Pixels>>>>,
    glide: Rc<RefCell<Option<Glide>>>,
    pub wrote: Option<(String, Instant)>,
    /// Последняя версия, до которой дошёл сам чат: в списке новая бывает раньше.
    known: Option<u32>,
}

fn passed(since: Instant) -> f32 {
    since.elapsed().as_secs_f32() * 1000.0
}

fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

fn words_of(chat: &Chat) -> [(Words, String); 2] {
    [(Words::Caption, chat.caption.clone()), (Words::Comment, chat.comment.clone())]
}

/// Отмеченное в сообщениях, на которые агент ещё не ответил.
fn sent_marks(chat: &Chat) -> Vec<(usize, Mark)> {
    let users = chat.messages.iter().enumerate().filter_map(|(at, message)| match message {
        Message::User { marks, version, .. } => Some((at, marks, version)),
        _ => None,
    });
    users
        .enumerate()
        .filter(|(i, (at, _, version))| {
            *i >= chat.answered && *at >= chat.foreign && **version == chat.version
        })
        .flat_map(|(_, (_, marks, _))| marks.iter().cloned().enumerate().map(|(i, mark)| (i + 1, mark)))
        .collect()
}

fn filming(live: &Live) -> Option<&Reel> {
    live.on.iter().find_map(|touch| match touch {
        Touch::Build { reel, .. } => reel.as_ref(),
        Touch::Photo(_) => None,
    })
}

/// Изменилось ли в новой версии отмеченное место.
fn is_touched(mark: &Mark, changes: &[Change], old: &Scene, new: &Scene) -> bool {
    let slide = mark.slide.unwrap_or(0) as usize;
    changes.iter().any(|change| match change.from.as_ref().or(change.to.as_ref()) {
        Some(Part::Photo(i)) => *i == slide && mark.x.is_some() && mark.layer.is_none(),
        Some(Part::Text(i, layer)) => {
            let is_inside = |x: f32, y: f32| {
                (layer.x..=layer.x + layer.w).contains(&x) && (layer.y..=layer.y + layer.h).contains(&y)
            };
            let is_same = match &mark.layer {
                Some(id) => *id == layer.id,
                None => mark.x.zip(mark.y).is_some_and(|(x, y)| is_inside(x, y)),
            };
            *i == slide && is_same
        }
        Some(Part::Slide(i)) => mark.x.is_some() && change.from.is_some() && *i == slide,
        Some(part) => {
            let row = match part {
                Part::Clip(_) => "video",
                Part::Line(_) | Part::Lines => "subtitles",
                Part::Music => "music",
                _ => return false,
            };
            let Some(from) = mark.at_ms else { return false };
            let to = mark.to_ms.unwrap_or(from + 1);
            // Метка на кадре ролика говорит о том, что на нём видно.
            let is_row = mark.layer.as_deref() == Some(row) || (mark.x.is_some() && row != "music");
            // Добавленное стоит на новом ролике, поэтому и место метки берётся там.
            let (from, to, scene) = if change.from.is_none() {
                let end = old.duration_ms().saturating_sub(1);
                let at = |ms: u64| cut::moment(&old.clips, &new.clips, ms.min(end));
                let (a, b) = (at(from), at(to.saturating_sub(1)));
                (a.min(b), a.max(b) + 1, new)
            } else {
                (from, to, old)
            };
            is_row && span(scene, part).is_none_or(|(start, end)| start < to && from < end)
        }
        None => false,
    })
}

/// Отрезок куска или фразы на своей сборке.
fn span(scene: &Scene, part: &Part) -> Option<(u64, u64)> {
    match part {
        Part::Clip(i) => {
            let start = scene.clips.iter().take(*i).map(|clip| clip.length_ms()).sum();
            Some((start, start + scene.clips.get(*i)?.length_ms()))
        }
        Part::Line(i) => scene.subtitles.get(*i).map(|line| (line.from_ms, line.to_ms)),
        _ => None,
    }
}

impl Trace {
    pub fn measure(&self, spot: Spot) -> impl IntoElement + use<> {
        let spots = self.spots.clone();
        canvas(
            move |bounds, window, _| {
                // Уехавшее за край ленты обводить нечего.
                if bounds.intersects(&window.content_mask().bounds) {
                    spots.borrow_mut().insert(spot, bounds);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full()
    }

    pub fn pins(&self) -> &[Pin] {
        &self.view.pins
    }

    /// После «Остановить» показывать нечего.
    pub fn stop(&mut self) {
        self.replay = None;
    }

    /// Сборка, которую агент сейчас делает из версии `from`.
    pub fn planned(&self, from: Option<u32>) -> Option<&Scene> {
        self.plan.as_ref().filter(|plan| Some(plan.from) == from).map(|plan| &plan.scene)
    }

    /// Насколько кусок `n` уже переехал и где он стоял: отрезок в долях прежнего ролика.
    pub fn drift(&self, n: usize, cx: &App) -> Option<(f32, (f32, f32), bool)> {
        let plan = self.plan.as_ref()?;
        let k = plan.progress(cx)?;
        let i = (*plan.pairs.get(n)?)?;
        let is_moved = plan.changes.iter().any(|change| {
            change.to == Some(Part::Clip(n)) && change.from.is_some() && change.what == diff::MOVED
        });
        Some((k, shares(&plan.old, &Part::Clip(i))?, is_moved))
    }

    /// То же для фразы: она едет вместе со своим куском.
    pub fn drift_line(&self, text: &str, cx: &App) -> Option<(f32, Option<(f32, f32)>)> {
        let plan = self.plan.as_ref()?;
        let k = plan.progress(cx)?;
        let i = plan.old.subtitles.iter().position(|line| line.text == text);
        Some((k, i.and_then(|i| shares(&plan.old, &Part::Line(i)))))
    }
}

impl Plan {
    fn progress(&self, cx: &App) -> Option<f32> {
        let k = passed(self.since) / 700.0;
        (k < 1.0 && !cx.reduce_motion()).then(|| ease_in_out(k))
    }
}

fn shares(scene: &Scene, part: &Part) -> Option<(f32, f32)> {
    let total = scene.duration_ms().max(1) as f32;
    span(scene, part).map(|(from, to)| (from as f32 / total, to as f32 / total))
}

type Shown = (Option<At>, Option<At>, &'static str);

/// Показывает отличия по очереди. `true` — уже все.
fn walk(shown: &[Shown], ms: f32, step: f32, is_still: bool, key: usize, view: &mut View) -> bool {
    let is_together = shown.len() > MANY;
    let steps = if is_together { 1 } else { shown.len() };
    let now = (ms / step) as usize;
    let is_over = is_still || now >= steps;
    for (i, (from, to, _)) in shown.iter().enumerate() {
        let turn = if is_together { 0 } else { i };
        let (grow, alpha) = if is_over || turn < now {
            (1.0, 1.0)
        } else if turn == now {
            let local = ms / step - now as f32;
            (ease_in_out(((local - 0.25) / 0.6).clamp(0.0, 1.0)), (local * 6.0).min(1.0))
        } else {
            (0.0, 0.0)
        };
        view.rings.push(Ring { from: *from, to: *to, grow, is_riding: false, alpha });
    }
    if !is_over {
        view.is_moving = true;
        let label =
            if is_together { "Показывает, что изменилось" } else { shown[now].2 };
        view.pointer = Some(Pointer {
            key: key + now,
            aim: Aim::Ring(if is_together { shown.len() - 1 } else { now }),
            label: label.into(),
            tone: Tone::Usual,
            alpha: 1.0,
        });
    }
    is_over
}

impl Workspace {
    /// Сверяет окно с работой агента после каждого её шага.
    pub fn follow_agent(&mut self, before: &[Chat], cx: &mut Context<Self>) {
        self.follow_about(cx);
        let live = self.live(cx);
        let Some(chat) = self.chat() else { return };
        let (id, version, words) = (chat.id, chat.version, words_of(chat));
        let was = before.iter().find(|was| was.id == id);
        let known = self
            .trace
            .known
            .unwrap_or_else(|| self.versions.iter().map(|version| version.n).max().unwrap_or(0));
        self.trace.known = Some(known.max(version.unwrap_or(0)));
        let find = |n: u32| self.versions.iter().find(|version| version.n == n);
        let mut is_new = false;
        if let Some(was) = was
            && was.busy
            && let (Some(from), Some(n)) = (was.version, version)
            && n > known
            && let (Some(old), Some(new)) = (find(from), find(n))
            && new.parent == Some(from)
        {
            let changes = diff::changes(&old.scene, &new.scene);
            let mut scene = new.scene.clone();
            diff::follow(&old.scene, &mut scene);
            let marks = sent_marks(was).into_iter().map(|(n, mark)| {
                let is_done = is_touched(&mark, &changes, &old.scene, &scene);
                (n, mark, is_done)
            });
            let replay = Replay {
                marks: marks.collect(),
                n,
                since: Instant::now(),
                old: old.scene.clone(),
                words: words_of(was),
                changes,
                was_shown: self.trace.planned(Some(from)).is_some(),
                is_answered: false,
            };
            self.trace.replay = Some(replay);
            is_new = true;
        }
        if live.is_none()
            && let Some(replay) = &mut self.trace.replay
        {
            replay.is_answered = true;
        }
        // Подпись и комментарий ложатся в чат на миг позже версии.
        if let Some(replay) = self.trace.replay.as_mut().filter(|replay| Some(replay.n) == version)
            && passed(replay.since) < SHOW
        {
            for ((part, old), (_, new)) in replay.words.iter_mut().zip(words) {
                if *old != new {
                    let place = Part::Words(*part);
                    let from = (!old.is_empty()).then(|| place.clone());
                    let what = match part {
                        Words::Caption => "Подпись изменена",
                        Words::Comment => "Комментарий изменён",
                    };
                    replay.changes.push(Change { from, to: Some(place), what });
                    *old = new;
                }
            }
        }
        self.follow_plan(live.as_ref(), version);
        if is_new {
            let longest = STEP * (MANY + 1) as f32 + SHOW + 100.0;
            self.notice_later(Duration::from_millis(longest as u64), cx);
            // При «Уменьшить движение» кадры никто не просит: конец показа наступает раньше.
            self.notice_later(Duration::from_millis(SHOW as u64 + 50), cx);
        }
    }

    fn follow_plan(&mut self, live: Option<&Live>, version: Option<u32>) {
        let target = live.and_then(filming).map(|reel| &reel.scene);
        let old = self.scene().filter(|scene| scene.is_video());
        let (Some(target), Some(old), Some(from)) = (target, old, version) else {
            self.trace.plan = None;
            return;
        };
        if self.trace.plan.as_ref().is_some_and(|plan| plan.from == from && Arc::ptr_eq(&plan.target, target))
        {
            return;
        }
        let (target, old, mut scene) = (target.clone(), old.clone(), Scene::clone(target));
        let changes = diff::changes(&old, &scene);
        let pairs = diff::follow(&old, &mut scene);
        self.trace.plan = Some(Plan { from, since: Instant::now(), target, old, scene, pairs, changes });
    }

    fn follow_about(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.as_ref().map(|client| client.id) else { return };
        let agents = &hub(cx).agents;
        let chats = self.chats.iter().filter(|chat| chat.client_id == client);
        let wrote = chats.filter_map(|chat| agents.live(chat.id)?.wrote).max_by_key(|(_, at)| *at);
        if wrote.is_some() && wrote != self.trace.wrote {
            self.trace.wrote = wrote;
            self.notice_later(WROTE, cx);
        }
    }

    fn notice_later(&self, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(after).await;
            let _ = view.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// Человек сам занялся постом: курсор не мешает.
    fn is_handling(&self) -> bool {
        self.field.is_some()
            || !self.draft().marks.is_empty()
            || self.is_caption_open
            || self.pull.is_some()
            || self.hand.is_held()
    }

    fn at(&self, part: &Part, scene: &Scene, total: u64) -> At {
        let on = |slide: usize, at: At| if slide == self.slide { at } else { At::Spot(Spot::Slide(slide)) };
        let row = |i: usize| {
            let (from, to) = span(scene, part).unwrap_or((0, total));
            let share = |ms: u64| (ms as f32 / total.max(1) as f32).min(1.0);
            At::Row(i, share(from), share(to))
        };
        match part {
            Part::Photo(i) => on(*i, At::Frame),
            Part::Text(i, layer) => on(*i, At::Share(layer.x, layer.y, layer.w, layer.h)),
            Part::Slide(i) => At::Spot(Spot::Slide(*i)),
            Part::Words(part) => At::Spot(Spot::Words(*part)),
            Part::Clip(_) => row(0),
            Part::Line(_) | Part::Lines => row(1),
            Part::Music => row(2),
        }
    }

    fn shown(&self, changes: &[Change], old: &Scene, new: &Scene) -> Vec<Shown> {
        let total = new.duration_ms();
        let shown = changes.iter().map(|change| {
            let to = change.to.as_ref().map(|part| match part {
                Part::Clip(n) => At::Spot(Spot::Clip(*n)),
                Part::Line(n) => At::Spot(Spot::Line(*n)),
                part => self.at(part, new, total),
            });
            // У фото и подписи прежнее место то же самое: пунктир лёг бы под рамку.
            let from = change.from.as_ref().filter(|part| {
                !matches!(part, Part::Photo(_) | Part::Words(_) | Part::Lines | Part::Music)
                    || change.to.is_none()
            });
            (from.map(|part| self.at(part, old, total)), to, change.what)
        });
        shown.collect()
    }

    pub fn look_at_agent(&mut self, cx: &mut Context<Self>) {
        self.trace.spots.borrow_mut().clear();
        let view = self.agent_view(cx).unwrap_or_default();
        if view.pointer.is_none() {
            self.trace.glide.take();
        }
        self.trace.view = Rc::new(view);
    }

    fn agent_view(&self, cx: &Context<Self>) -> Option<View> {
        let (chat, scene) = (self.chat()?, self.scene()?);
        let is_still = cx.reduce_motion();
        let live = self.live(cx);
        let mut view = Vec::new();
        if let Some(replay) = self.trace.replay.as_ref().filter(|replay| Some(replay.n) == chat.version)
            && self.replay_view(replay, scene, is_still, live.is_some(), &mut view)
        {
            return view.pop();
        }
        let is_failed = matches!(chat.messages.last(), Some(Message::Failure { .. }));
        if live.is_none() && !is_failed && chat.asked.is_none() {
            return None;
        }
        let mut view = view.pop().unwrap_or_default();
        let marks = sent_marks(chat);
        view.pins.extend(marks.into_iter().map(|(n, mark)| Pin { n, mark, is_done: false, alpha: 1.0 }));
        let is_handling = self.is_handling();

        let seen: Vec<At> = view
            .pins
            .iter()
            .filter(|pin| !pin.is_done)
            .filter_map(|pin| self.mark_at(&pin.mark, cx))
            .collect();
        let rest = |i: usize| {
            let at = seen.get(i.min(seen.len().saturating_sub(1))).copied();
            Aim::At(at.unwrap_or(At::Share(0.7, 0.7, 0.0, 0.0)))
        };
        let point = |key, aim, label: String, tone| Some(Pointer { key, aim, label, tone, alpha: 1.0 });
        let Some(live) = live else {
            let (label, tone) = if is_failed {
                ("Не вышло", Tone::Bad)
            } else {
                ("Ждёт ваше «да»", Tone::Usual)
            };
            let last = seen.len().saturating_sub(1);
            view.pointer = point(last, rest(last), label.into(), tone).filter(|_| !is_handling);
            return Some(view);
        };

        let since = live.since.elapsed();
        let seconds = since.as_secs();
        let photo = live.on.iter().find_map(|touch| match touch {
            Touch::Photo(files) => Some(files),
            Touch::Build { .. } => None,
        });
        if live.now == OFFLINE {
            view.pointer = point(0, rest(0), OFFLINE.into(), Tone::Pale);
        } else if let Some(files) = photo {
            let at = self.photo_at(files, scene, chat.client_id, cx);
            view.is_shimmering = matches!(at, Some(At::Frame));
            view.pointer = match at {
                Some(at) => {
                    view.rings.push(Ring {
                        from: None,
                        to: Some(at),
                        grow: 1.0,
                        is_riding: false,
                        alpha: 1.0,
                    });
                    let aim = Aim::Ring(view.rings.len() - 1);
                    point(100, aim, format!("Перерисовывает фото · {seconds} с"), Tone::Usual)
                }
                None => point(0, rest(0), format!("Рисует картинку · {seconds} с"), Tone::Usual),
            };
        } else if let Some(reel) = filming(&live).filter(|_| scene.is_video()) {
            let plan = self.trace.plan.as_ref().filter(|plan| Some(plan.from) == chat.version);
            let is_shown = plan.is_none_or(|plan| {
                let shown = self.shown(&plan.changes, &plan.old, &plan.scene);
                let is_over = walk(&shown, passed(plan.since), MOVE, is_still, 200, &mut view);
                view.rings.iter_mut().for_each(|ring| ring.is_riding = true);
                is_over
            });
            if is_shown {
                view.is_shimmering = true;
                view.rings.iter_mut().for_each(|ring| ring.alpha = 0.45);
                let aim = Aim::At(At::Share(0.4, 0.35, 0.0, 0.0));
                view.pointer = point(300, aim, format!("Собирает ролик · {}%", reel.percent), Tone::Usual);
            }
        } else if live.on.iter().any(|touch| matches!(touch, Touch::Build { .. })) {
            let last = seen.len().saturating_sub(1);
            view.pointer = point(last, rest(last), "Собирает версию".into(), Tone::Usual);
        } else {
            let looked = (since.as_millis() / LOOK) as usize;
            let is_looking = live.lines.is_empty() && live.now == "Думаю" && looked < seen.len();
            let i = if is_looking { looked } else { seen.len().saturating_sub(1) };
            let label = match live.now.as_str() {
                _ if is_looking => "Смотрит метки",
                "Думаю" => "Думает",
                _ => "Работает",
            };
            view.pointer = point(i, rest(i), label.into(), Tone::Usual);
        }
        if is_handling {
            view.pointer = None;
            view.rings.clear();
            view.is_moving = false;
        }
        Some(view)
    }

    /// `true` — отличия ещё показываются. Иначе в `out` остаются только непройденные метки.
    fn replay_view(
        &self,
        replay: &Replay,
        scene: &Scene,
        is_still: bool,
        is_live: bool,
        out: &mut Vec<View>,
    ) -> bool {
        let is_live = is_live && !replay.is_answered;
        let mut view = View::default();
        let shown = self.shown(&replay.changes, &replay.old, scene);
        let ms = passed(replay.since);
        let is_short = is_still || replay.was_shown;
        let steps = match shown.len() {
            _ if is_short => 0.0,
            n if n > MANY => STEP,
            n => STEP * n as f32,
        };
        let rest = steps + SHOW - ms;
        let is_active = rest > 0.0 && !shown.is_empty();
        let alpha = if is_still { 1.0 } else { (rest / FADE).clamp(0.0, 1.0) };
        let pins = replay.marks.iter().filter_map(|&(n, ref mark, is_done)| {
            let is_kept = is_active || (is_live && !is_done);
            let alpha = if is_done || !is_live { alpha } else { 1.0 };
            is_kept.then(|| Pin { n, mark: mark.clone(), is_done, alpha })
        });
        view.pins.extend(pins);
        if is_active && !self.is_handling() {
            if walk(&shown, ms, STEP, is_short, 400, &mut view) {
                view.rings.iter_mut().for_each(|ring| ring.alpha = alpha);
                let last = shown.len() - 1;
                view.pointer = Some(Pointer {
                    key: if shown.len() > MANY { 400 } else { 400 + last },
                    aim: Aim::Ring(last),
                    label: "Готово".into(),
                    tone: Tone::Usual,
                    alpha,
                });
            }
            view.is_moving = !is_still;
        }
        out.push(view);
        is_active
    }

    /// Где стоит курсор у метки, если её сейчас видно.
    fn mark_at(&self, mark: &Mark, cx: &Context<Self>) -> Option<At> {
        if let (Some(x), Some(y)) = (mark.x, mark.y) {
            return self.is_here(mark, cx).then_some(At::Share(x, y, 0.0, 0.0));
        }
        let row = ROWS.iter().position(|(id, ..)| Some(*id) == mark.layer.as_deref())?;
        let total = self.scene()?.duration_ms().max(1) as f32;
        let share = |ms: u64| (ms as f32 / total).min(1.0);
        Some(At::Row(row, share(mark.at_ms?), share(mark.to_ms?)))
    }

    /// Стоит ли переделываемый снимок в посте, и где.
    fn photo_at(&self, files: &[PathBuf], scene: &Scene, client: i64, cx: &Context<Self>) -> Option<At> {
        let store = &hub(cx).store;
        let is_it = |name: &str| store.file(client, name).is_ok_and(|path| files.contains(&path));
        if let Some(n) = scene.clips.iter().position(|clip| is_it(&clip.file)) {
            return Some(At::Spot(Spot::Clip(n)));
        }
        let has = |slide: &lasysmm_core::model::Slide| slide.image.as_deref().is_some_and(is_it);
        if scene.slides.get(self.slide).is_some_and(has) {
            return Some(At::Frame);
        }
        scene.slides.iter().position(has).map(|n| At::Spot(Spot::Slide(n)))
    }

    /// Блик по кадру, над которым агент работает. Его двигает видеокарта, окно при этом не перерисовывается.
    pub fn shimmer(&self, width: f32, height: f32, cx: &App) -> Option<Div> {
        if !self.trace.view.is_shimmering || cx.reduce_motion() {
            return None;
        }
        const SIDE: f32 = 128.0;
        let cover = height * 1.25;
        // Видна только середина рисунка: дальше полоса шла бы за краем кадра.
        let far = width / 2.0 + cover * 0.25;
        let pose = |x: f32| {
            let k = cover / SIDE;
            Transformation::scale(size(k, k)).with_translation(point(px(x), px(0.0)))
        };
        let run = TimedTransformation::new(Duration::from_millis(1800))
            .from(pose(-far))
            .to(pose(far))
            .with_max_fps(30.0);
        let band = ui::icon("shimmer", SIDE, lilac())
            .absolute()
            .left(px((width - SIDE) / 2.0))
            .top(px((height - SIDE) / 2.0))
            .with_timed_transformation(run);
        Some(div().absolute().inset_0().overflow_hidden().child(band))
    }

    /// Курсор и рамки поверх всего поста. Это только рисунок: нажатия проходят сквозь него.
    pub fn agent_layer(&self) -> impl IntoElement + use<> {
        let view = self.trace.view.clone();
        let (spots, glide) = (self.trace.spots.clone(), self.trace.glide.clone());
        let (frame, tracks) = (self.picture.clone(), self.track_bounds.clone());
        canvas(
            |_, _, _| {},
            move |room, _, window, cx| {
                let place = |at: At| -> Option<Bounds<Pixels>> {
                    let frame = frame.get();
                    let part = |bounds: Bounds<Pixels>, x: f32, y: Pixels, w: f32, h: Pixels| Bounds {
                        origin: bounds.origin + point(bounds.size.width * x, y),
                        size: size(bounds.size.width * w, h),
                    };
                    match at {
                        At::Frame => Some(frame),
                        At::Share(x, y, w, h) => {
                            Some(part(frame, x, frame.size.height * y, w, frame.size.height * h))
                        }
                        At::Spot(spot) => spots.borrow().get(&spot).copied(),
                        At::Row(i, from, to) => {
                            let (_, _, top, height) = ROWS[i];
                            Some(part(tracks.get(), from, px(top), to - from, px(height)))
                        }
                    }
                };
                let rings: Vec<_> = view.rings.iter().map(|ring| paint_ring(ring, &place, window)).collect();
                let mut is_moving = view.is_moving;
                if let Some(pointer) = &view.pointer {
                    let goal = match pointer.aim {
                        Aim::At(at) => place(at).map(|at| match at.size.width > px(0.0) {
                            true => at.center(),
                            false => at.origin + point(px(4.0), px(4.0)),
                        }),
                        Aim::Ring(i) => rings.get(i).copied().flatten().map(|ring| {
                            let inner = ring.size.map(|side| (side * 0.5).min(px(26.0)));
                            ring.bottom_right() - point(inner.width, inner.height)
                        }),
                    };
                    if let Some(goal) = goal {
                        let (at, is_gliding) = step(&mut glide.borrow_mut(), pointer.key, goal, cx);
                        is_moving |= is_gliding;
                        paint_pointer(pointer, at, room, window, cx);
                    }
                }
                if is_moving {
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

fn step(glide: &mut Option<Glide>, key: usize, goal: Point<Pixels>, cx: &App) -> (Point<Pixels>, bool) {
    let now = Instant::now();
    let glide = glide.get_or_insert(Glide { key, from: goal, at: goal, since: now });
    if glide.key != key {
        *glide = Glide { key, from: glide.at, at: glide.at, since: now };
    }
    let k = if cx.reduce_motion() { 1.0 } else { (passed(glide.since) / 420.0).min(1.0) };
    glide.at = glide.from + (goal - glide.from) * ease_in_out(k);
    (glide.at, k < 1.0)
}

/// Рисует рамку на пути от прежнего места к новому и отдаёт, где она сейчас.
fn paint_ring(
    ring: &Ring,
    place: &impl Fn(At) -> Option<Bounds<Pixels>>,
    window: &mut Window,
) -> Option<Bounds<Pixels>> {
    let (from, to) = (ring.from.and_then(place), ring.to.and_then(place));
    let is_frame = matches!(ring.to, Some(At::Frame));
    let ghost = ring.alpha * (1.0 - ring.grow);
    if let Some(from) = from.filter(|_| ghost > 0.0) {
        let line: Hsla = rgb(0x8f6cf0).into();
        window.paint_quad(quad(
            from,
            px(6.0),
            gpui::transparent_black(),
            px(1.5),
            line.opacity(ghost),
            BorderStyle::Dashed,
        ));
    }
    let (at, alpha) = match (from, to) {
        (Some(from), Some(to)) => {
            let k = if ring.is_riding { 1.0 } else { ring.grow };
            let mixed = |a: Pixels, b: Pixels| a + (b - a) * k;
            let origin = point(mixed(from.origin.x, to.origin.x), mixed(from.origin.y, to.origin.y));
            let side = size(mixed(from.size.width, to.size.width), mixed(from.size.height, to.size.height));
            (Bounds { origin, size: side }, ring.alpha)
        }
        (None, Some(to)) => (to, ring.alpha),
        // Исчезнувшее гаснет на своём прежнем месте.
        (Some(from), None) => (from, ghost),
        (None, None) => return None,
    };
    if alpha > 0.0 {
        let bounds = if is_frame { at } else { at.dilate(px(4.0)) };
        let radius = px(if is_frame { 0.0 } else { 6.0 });
        for (wide, faint) in [(6.0, 0.12), (3.0, 0.22)] {
            window.paint_quad(quad(
                bounds.dilate(px(wide)),
                radius + px(wide),
                gpui::transparent_black(),
                px(wide),
                lilac().opacity(faint * alpha),
                BorderStyle::Solid,
            ));
        }
        let fill = lilac().opacity(if is_frame { 0.03 } else { 0.1 } * alpha);
        let line = lilac().opacity(alpha);
        window.paint_quad(quad(bounds, radius, fill, px(2.5), line, BorderStyle::Solid));
    }
    Some(at)
}

fn paint_pointer(
    pointer: &Pointer,
    at: Point<Pixels>,
    room: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let color = if pointer.tone == Tone::Bad { rgb(0xff9188).into() } else { lilac() };
    let alpha = pointer.alpha * if pointer.tone == Tone::Pale { 0.55 } else { 1.0 };
    // Остриё в рисунке стоит не в самом углу.
    let arrow = Bounds { origin: at - point(px(2.6), px(2.6)), size: size(px(24.0), px(26.4)) };
    for (name, color) in [("icons/cursor-line.svg", ink()), ("icons/cursor.svg", color)] {
        let whole = TransformationMatrix::unit();
        if let Err(error) = window.paint_svg(arrow, name.into(), None, whole, color.opacity(alpha), cx) {
            tracing::warn!(error = format!("{error:#}"), "курсор агента");
        }
    }
    let run = TextRun {
        len: pointer.label.len(),
        font: gpui::Font { weight: FontWeight::SEMIBOLD, ..font(FONT) },
        color: ink().opacity(alpha),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(pointer.label.clone().into(), px(12.0), &[run], None);
    let plate = size(line.width() + px(18.0), px(24.0));
    let corner = point(
        (at.x + px(17.0)).min(room.right() - plate.width - px(6.0)),
        (at.y + px(20.0)).min(room.bottom() - plate.height - px(6.0)),
    );
    let round = gpui::Corners { top_left: px(2.0), ..gpui::Corners::all(px(8.0)) };
    let bounds = Bounds { origin: corner, size: plate };
    window.paint_quad(quad(
        bounds,
        round,
        color.opacity(alpha),
        px(0.0),
        gpui::transparent_black(),
        BorderStyle::Solid,
    ));
    let start = corner + point(px(9.0), px(0.0));
    if let Err(error) = line.paint(start, plate.height, TextAlign::Left, None, window, cx) {
        tracing::warn!(error = format!("{error:#}"), "подпись курсора");
    }
}

/// Рамка вокруг раздела документа, который агент только что записал.
pub fn written(section: &str, at: Instant, body: impl IntoElement, cx: &App) -> Div {
    let ring = div()
        .absolute()
        .top(px(-8.0))
        .bottom(px(-8.0))
        .left(px(-12.0))
        .right(px(-12.0))
        // Линия рамки ложится поверх вложенного, поэтому подпись стоит рядом с ней, а не внутри.
        .child(div().size_full().rounded(px(8.0)).border_2().border_color(lilac()).bg(lilac().opacity(0.07)))
        .child(
            div()
                .absolute()
                .top(px(-11.0))
                .right(px(12.0))
                .h(px(24.0))
                .px(px(9.0))
                .rounded(px(8.0))
                .bg(lilac())
                .text_color(ink())
                .text_size(px(12.0))
                .line_height(px(24.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("Записал «{section}»")),
        );
    let ring = if cx.reduce_motion() {
        ring.into_any_element()
    } else {
        let key = gpui::SharedString::from(format!("wrote-{section}-{at:?}"));
        let fade = FADE / WROTE.as_millis() as f32;
        ring.with_animation(key, Animation::new(WROTE), move |ring, done| {
            ring.opacity((done * 12.0).min((1.0 - done) / fade).min(1.0))
        })
        .into_any_element()
    };
    div().relative().child(body).child(ring)
}

pub fn is_fresh(at: Instant) -> bool {
    at.elapsed() < WROTE
}

/// Между прежним местом на дорожке и новым.
pub fn between(old: (f32, f32), new: (f32, f32), k: f32) -> (f32, f32) {
    (mix(old.0, new.0, k), mix(old.1, new.1, k))
}

#[cfg(test)]
mod tests {
    use lasysmm_core::model::Clip;

    use super::*;

    #[test]
    fn an_added_clip_ticks_only_the_marks_it_landed_on() {
        let clip = |file: &str| Clip { file: file.into(), to_ms: 2_000, ..Clip::default() };
        let scene = |files: &[&str]| Scene {
            clips: files.iter().map(|file| clip(file)).collect(),
            ..Scene::default()
        };
        let mark =
            Mark { at_ms: Some(0), to_ms: Some(3_000), layer: Some("video".into()), ..Mark::default() };
        let is_ticked = |files: &[&str]| {
            let (old, mut new) = (scene(&["а", "б"]), scene(files));
            let changes = diff::changes(&old, &new);
            diff::follow(&old, &mut new);
            is_touched(&mark, &changes, &old, &new)
        };
        assert!(!is_ticked(&["а", "б", "в"]));
        assert!(is_ticked(&["а", "в", "б"]));
    }
}
