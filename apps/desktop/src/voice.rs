use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, Window, div, prelude::*, px};
use lasysmm_core::RUNTIME;
use lasysmm_core::llm::{Llm, LlmError};
use lasysmm_core::spend::Meter;
use lasysmm_core::voice::{Recorder, join};

use crate::app::{Place, Workspace};
use crate::chat::clock;
use crate::hub::hub;
use crate::settings::Page;
use crate::theme::colors;
use crate::ui;

/// Черновик, в который диктуют.
#[derive(Clone, Copy)]
pub struct Target {
    place: Place,
    fresh: i64,
    attempt: i64,
    key: (i64, i64),
}

/// Диктовка: идущая запись и фразы, которые ещё не стали текстом. Она одна.
pub struct Voice {
    at: Target,
    /// Ответ на брошенную не тронет следующую.
    id: u64,
    /// `None` — запись закончена, остались ответы модели.
    recorder: Option<(Recorder, Instant)>,
    /// По порядку речи. Первая уже отправлена, когда `is_asking`.
    queue: VecDeque<Vec<u8>>,
    is_asking: bool,
    /// Про ждущий текст уже предупредили при закрытии окна.
    is_warned: bool,
}

/// Что не вышло. У каждого черновика своё: новая запись в другом чате его не сотрёт.
pub struct Trouble {
    /// Запись остаётся, чтобы не диктовать заново.
    wav: Option<Vec<u8>>,
    text: String,
    needs_settings: bool,
    at: Target,
}

impl Workspace {
    fn target(&self) -> Target {
        Target { place: self.place, fresh: self.fresh_key(), attempt: self.attempt, key: self.draft_key() }
    }

    /// Диктовка этого черновика, а не чужого.
    fn voice_here(&self) -> Option<&Voice> {
        self.voice.as_ref().filter(|voice| voice.at.key == self.draft_key())
    }

    /// Пока голос не стал текстом, сообщение не уходит.
    pub fn is_dictating(&self) -> bool {
        self.voice_here().is_some()
    }

    /// Правда один раз на фразу: закрытие окна спрашивает про каждую несохранённую.
    pub fn warn_of_reading(&mut self) -> bool {
        match &mut self.voice {
            Some(voice) if !voice.queue.is_empty() => !std::mem::replace(&mut voice.is_warned, true),
            _ => false,
        }
    }

    /// Чаты или клиента удаляют: их запись не платится, а ответ уже отправленной некуда класть.
    pub fn forget_voice(&mut self, is_gone: impl Fn((i64, i64)) -> bool) {
        if self.voice.as_ref().is_some_and(|voice| is_gone(voice.at.key)) {
            self.voice = None;
        }
        self.troubles.retain(|key, _| !is_gone(*key));
        self.unsaved.retain(|key, _| !is_gone(*key));
    }

    pub fn is_recording(&self) -> bool {
        self.voice.as_ref().is_some_and(|voice| voice.recorder.is_some())
    }

    pub fn dictate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        // Фокус ставим по нажатию: ответ модели придёт позже и отнял бы его у другого поля.
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        if self.is_recording() {
            return self.finish_voice(window, cx);
        }
        if self.voice.is_some() {
            self.notice = Some("Прежняя запись ещё разбирается".into());
            return cx.notify();
        }
        let at = self.target();
        // Новый отказ встал бы на место прежней записи, поэтому сначала решают, что с ней.
        if self.troubles.get(&at.key).is_some_and(|old| old.wav.is_some()) {
            self.notice = Some("Сначала повторите или уберите прежнюю запись".into());
            return cx.notify();
        }
        self.troubles.remove(&at.key);
        if hub(cx).settings.voice.is_none() {
            return self.fail_voice(None, "Не выбрана модель для голоса".into(), true, at, cx);
        }
        match Recorder::start() {
            Ok(recorder) => {
                let id = self.begin_voice(at, Some((recorder, Instant::now())), VecDeque::new());
                cx.spawn_in(window, async move |view, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_millis(200)).await;
                        let listening =
                            view.update_in(cx, |view, window, cx| view.cut_phrase(id, window, cx));
                        if !matches!(listening, Ok(true)) {
                            return;
                        }
                    }
                })
                .detach();
                cx.notify();
            }
            Err(error) => self.fail_voice(None, error.to_string(), false, at, cx),
        }
    }

    fn begin_voice(
        &mut self,
        at: Target,
        recorder: Option<(Recorder, Instant)>,
        queue: VecDeque<Vec<u8>>,
    ) -> u64 {
        self.asked_voice += 1;
        let id = self.asked_voice;
        self.voice = Some(Voice { at, id, recorder, queue, is_asking: false, is_warned: false });
        id
    }

    /// `false` — эта запись уже не идёт.
    fn cut_phrase(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(voice) = self.voice.as_mut().filter(|voice| voice.id == id) else { return false };
        let Some((recorder, _)) = &voice.recorder else { return false };
        if let Some(phrase) = recorder.take_phrase() {
            voice.queue.push_back(phrase);
            self.ask_next(window, cx);
            cx.notify();
        }
        true
    }

    fn fail_voice(
        &mut self,
        wav: Option<Vec<u8>>,
        text: String,
        needs_settings: bool,
        at: Target,
        cx: &mut Context<Self>,
    ) {
        self.troubles.insert(at.key, Trouble { wav, text, needs_settings, at });
        cx.notify();
    }

    /// Поле, в которое диктуют, ушло с экрана, или запись больше не растёт: она заканчивается сама.
    pub fn watch_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Voice { at, recorder, .. }) = &self.voice else { return };
        // Нового клиента бросили вместе с набранным: платить за запись незачем.
        if at.fresh == 0 && at.attempt != self.attempt {
            self.voice = None;
            return cx.notify();
        }
        let Some((recorder, _)) = recorder else { return };
        if !self.composer_shown.get() || at.key != self.draft_key() || recorder.is_over() {
            self.finish_voice(window, cx);
        }
    }

    fn finish_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(voice) = self.voice.as_mut() else { return };
        let Some((recorder, _)) = voice.recorder.take() else { return };
        let at = voice.at;
        match recorder.finish() {
            Ok(tail) => voice.queue.extend(tail),
            Err(error) => self.fail_voice(None, error.to_string(), false, at, cx),
        }
        self.ask_next(window, cx);
        cx.notify();
    }

    /// Платный запрос на фразу: уходит один раз, повтор только по кнопке.
    fn ask_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(voice) = self.voice.as_mut() else { return };
        // Нового клиента уже бросили: остальные фразы не платим.
        if voice.at.fresh == 0 && voice.at.attempt != self.attempt {
            self.voice = None;
            return cx.notify();
        }
        if voice.is_asking {
            return;
        }
        let Some(wav) = voice.queue.front().cloned() else {
            if voice.recorder.is_none() {
                self.voice = None;
                self.close_warning = None;
                cx.notify();
            }
            return;
        };
        voice.is_asking = true;
        let id = voice.id;
        let model = hub(cx).settings.voice.clone();
        let store = &hub(cx).store;
        // До первого сообщения чата ещё нет, расход идёт на клиента.
        let meter = match voice.at.key {
            (0, client) => Meter::client(store, Some(client).filter(|id| *id > 0)),
            (chat, _) => Meter::chat(store, chat),
        };
        let asked = RUNTIME.spawn(async move {
            match Llm::of(model.as_ref(), &meter) {
                Ok(llm) => llm.transcribe(&wav).await,
                Err(error) => Err(error),
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let answered = asked.await.ok();
            let _ = view.update_in(cx, |view, window, cx| view.hear(id, answered, window, cx));
        })
        .detach();
    }

    fn hear(
        &mut self,
        id: u64,
        answered: Option<Result<String, LlmError>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(voice) = self.voice.as_mut().filter(|voice| voice.id == id) else { return };
        let at = voice.at;
        voice.is_asking = false;
        let phrase = voice.queue.pop_front();
        match answered {
            Some(Ok(said)) => {
                voice.is_warned = false;
                self.close_warning = None;
                self.put_said(&said, at, window, cx);
                self.ask_next(window, cx);
            }
            Some(Err(error)) => {
                let needs_settings = error.needs_settings();
                self.stop_at(phrase, error.to_string(), needs_settings, cx);
            }
            None => self.stop_at(phrase, "Запись не разобралась".into(), false, cx),
        }
        cx.notify();
    }

    /// Фраза не разобралась: запись кончается, а всё нераспознанное ждёт «Повторить» одним куском.
    fn stop_at(
        &mut self,
        phrase: Option<Vec<u8>>,
        text: String,
        needs_settings: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut voice) = self.voice.take() else { return };
        if let Some((recorder, _)) = voice.recorder.take()
            && let Ok(tail) = recorder.finish()
        {
            voice.queue.extend(tail);
        }
        self.close_warning = None;
        let rest = join(phrase.into_iter().chain(voice.queue));
        self.fail_voice(Some(rest), text, needs_settings, voice.at, cx);
    }

    fn put_said(&mut self, said: &str, at: Target, window: &mut Window, cx: &mut Context<Self>) {
        // Нового клиента, которому диктовали, уже бросили.
        if at.fresh == 0 && at.attempt != self.attempt {
            return;
        }
        let join = |before: &str| {
            let before = before.trim_end();
            if before.is_empty() { said.to_owned() } else { format!("{before} {said}") }
        };
        // Прежнее ещё не записалось: новое встаёт за ним, а не раньше.
        if let Some((_, waiting)) = self.unsaved.get_mut(&at.key) {
            *waiting = format!("{waiting} {said}");
            return;
        }
        // Сначала в черновик, потом в поле: не записанный текст не пропадёт вместе с полем.
        let is_here = at.key == self.draft_key();
        let typed = is_here.then(|| self.composer.read(cx).value().to_string());
        // Правят середину, пока говорят: курсор остаётся там.
        let cursor = typed
            .as_ref()
            .map(|typed| (self.composer.read(cx).cursor(), typed.trim_end().len()))
            .filter(|(cursor, end)| cursor < end)
            .map(|(cursor, _)| cursor);
        let mut text = String::new();
        let is_saved = self.edit_draft_of(at.place, at.fresh, cx, |draft| {
            text = join(typed.as_deref().unwrap_or(&draft.text));
            draft.text = text.clone();
        });
        if !is_saved {
            let (_, waiting) = self.unsaved.entry(at.key).or_insert_with(|| (at, String::new()));
            *waiting = format!("{waiting} {said}").trim_start().to_owned();
        } else if is_here {
            self.composer.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                // set_cursor_position забрал бы фокус.
                let at = cursor.unwrap_or_else(|| input.text().len());
                input.set_selected_range(at..at, cx);
            });
        }
    }

    fn save_said(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((at, said)) = self.unsaved.remove(&self.draft_key()) {
            self.put_said(&said, at, window, cx);
        }
        cx.notify();
    }

    /// Нераспознанное выбрасывается, появившийся в поле текст остаётся.
    pub fn cancel_voice(&mut self, cx: &mut Context<Self>) {
        if self.is_recording() {
            self.voice = None;
            self.close_warning = None;
            cx.notify();
        }
    }

    fn retry_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.is_some() {
            self.notice = Some("Прежняя запись ещё разбирается".into());
            return cx.notify();
        }
        // Просьба разобраться с записью больше не нужна.
        self.notice = None;
        if let Some(Trouble { wav: Some(wav), at, .. }) = self.troubles.remove(&self.draft_key()) {
            self.begin_voice(at, None, VecDeque::from([wav]));
            self.ask_next(window, cx);
        }
        cx.notify();
    }

    /// Оплаченный текст, который не записался: ждёт «Сохранить» или крестика.
    pub fn voice_unsaved(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, said) = self.unsaved.get(&self.draft_key())?;
        let c = colors(cx);
        let card = div()
            .p(px(10.0))
            .rounded(px(12.0))
            .bg(c.bad_soft)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c.bad)
                    .child(ui::text(format!("Не сохранилось: «{said}»"))),
            )
            .child(
                ui::outlined("voice-save", "Сохранить", cx)
                    .on_click(cx.listener(|view, _, window, cx| view.save_said(window, cx))),
            )
            .child(ui::icon_button("voice-forget", "close", "Убрать", cx).on_click(cx.listener(
                |view, _, _, cx| {
                    view.unsaved.remove(&view.draft_key());
                    cx.notify();
                },
            )));
        Some(card.into_any_element())
    }

    /// Микрофон рядом с «Отправить».
    pub fn voice_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let row = div().flex().flex_none().items_center().gap(px(4.0));
        let dictate = cx.listener(|view, _, window, cx| view.dictate(window, cx));
        let waiting =
            || div().size(px(32.0)).flex().items_center().justify_center().child(ui::spinner(16.0, cx));
        match self.voice_here() {
            Some(Voice { recorder: Some((_, since)), queue, .. }) => {
                let time = clock(since.elapsed().as_millis() as u64);
                let is_reading = !queue.is_empty();
                row.when(is_reading, |row| row.child(waiting()))
                    .child(
                        div().text_size(px(13.0)).text_color(c.bad).child(ui::text(time).named("voice-time")),
                    )
                    .child(
                        ui::icon_button("cancel-voice", "close", "Отменить запись", cx)
                            .on_click(cx.listener(|view, _, _, cx| view.cancel_voice(cx))),
                    )
                    .child(
                        ui::round_button("dictate", "mic", "Закончить запись", cx)
                            .border_color(c.bad)
                            .bg(c.bad_soft)
                            .on_click(dictate),
                    )
            }
            Some(_) => row.child(waiting()),
            None => row
                .child(ui::icon_button("dictate", "mic", "Надиктовать", cx).size(px(32.0)).on_click(dictate)),
        }
        .into_any_element()
    }

    pub fn voice_trouble(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let trouble = self.troubles.get(&self.draft_key())?;
        let c = colors(cx);
        let (text, has_wav, needs_settings) =
            (trouble.text.clone(), trouble.wav.is_some(), trouble.needs_settings);
        let card = div()
            .p(px(10.0))
            .rounded(px(12.0))
            .bg(c.bad_soft)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().text_color(c.bad).child(ui::text(text)))
            .when(needs_settings, |card| {
                card.child(
                    ui::outlined("voice-settings", "Открыть настройки", cx)
                        .on_click(|_, _, cx| crate::settings::open(Some(Page::Models), cx)),
                )
            })
            .when(has_wav, |card| {
                card.child(
                    ui::outlined("voice-retry", "Повторить", cx)
                        .on_click(cx.listener(|view, _, window, cx| view.retry_voice(window, cx))),
                )
            })
            .child(ui::icon_button("voice-dismiss", "close", "Убрать", cx).on_click(cx.listener(
                |view, _, _, cx| {
                    view.troubles.remove(&view.draft_key());
                    view.notice = None;
                    cx.notify();
                },
            )));
        Some(card.into_any_element())
    }
}
