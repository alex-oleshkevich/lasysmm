use std::time::Instant;

use gpui::{AnyElement, Context, Window, div, prelude::*, px};
use lasysmm_core::RUNTIME;
use lasysmm_core::llm::Llm;
use lasysmm_core::spend::Meter;
use lasysmm_core::voice::Recorder;

use crate::app::{Place, Workspace};
use crate::chat::clock;
use crate::hub::hub;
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

/// Запись, которая идёт или разбирается. Она одна.
pub enum Voice {
    Recording {
        recorder: Recorder,
        since: Instant,
        at: Target,
    },
    Reading {
        at: Target,
        /// Номер запроса: ответ на брошенный не тронет следующий.
        id: u64,
        /// Про этот запрос уже предупредили при закрытии окна.
        is_warned: bool,
    },
}

impl Voice {
    fn at(&self) -> Target {
        match self {
            Self::Recording { at, .. } | Self::Reading { at, .. } => *at,
        }
    }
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
        self.voice.as_ref().filter(|voice| voice.at().key == self.draft_key())
    }

    /// Пока голос не стал текстом, сообщение не уходит.
    pub fn is_dictating(&self) -> bool {
        self.voice_here().is_some()
    }

    /// Правда один раз на запрос: закрытие окна спрашивает про каждую оплаченную запись.
    pub fn warn_of_reading(&mut self) -> bool {
        match &mut self.voice {
            Some(Voice::Reading { is_warned, .. }) => !std::mem::replace(is_warned, true),
            _ => false,
        }
    }

    /// Чаты или клиента удаляют: их запись не платится, а ответ уже отправленной некуда класть.
    pub fn forget_voice(&mut self, is_gone: impl Fn((i64, i64)) -> bool) {
        if self.voice.as_ref().is_some_and(|voice| is_gone(voice.at().key)) {
            self.voice = None;
        }
        self.troubles.retain(|key, _| !is_gone(*key));
        self.unsaved.retain(|key, _| !is_gone(*key));
    }

    pub fn is_recording(&self) -> bool {
        matches!(self.voice, Some(Voice::Recording { .. }))
    }

    pub fn dictate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        // Фокус ставим по нажатию: ответ модели придёт позже и отнял бы его у другого поля.
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        match self.voice {
            Some(Voice::Recording { .. }) => return self.finish_voice(window, cx),
            Some(Voice::Reading { .. }) => {
                self.notice = Some("Прежняя запись ещё разбирается".into());
                return cx.notify();
            }
            None => {}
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
                self.voice = Some(Voice::Recording { recorder, since: Instant::now(), at });
                cx.notify();
            }
            Err(error) => self.fail_voice(None, error.to_string(), false, at, cx),
        }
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
        let Some(Voice::Recording { recorder, at, .. }) = &self.voice else { return };
        // Нового клиента бросили вместе с набранным: платить за запись незачем.
        if at.fresh == 0 && at.attempt != self.attempt {
            return self.cancel_voice(cx);
        }
        if !self.composer_shown.get() || at.key != self.draft_key() || recorder.is_over() {
            self.finish_voice(window, cx);
        }
    }

    fn finish_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Voice::Recording { recorder, at, .. }) = self.voice.take() else { return };
        match recorder.finish() {
            Ok(wav) => self.read_voice(wav, at, window, cx),
            Err(error) => self.fail_voice(None, error.to_string(), false, at, cx),
        }
        cx.notify();
    }

    /// Платный запрос: уходит один раз, повтор только по кнопке.
    fn read_voice(&mut self, wav: Vec<u8>, at: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.asked_voice += 1;
        let id = self.asked_voice;
        self.voice = Some(Voice::Reading { at, id, is_warned: false });
        let model = hub(cx).settings.voice.clone();
        let store = &hub(cx).store;
        // До первого сообщения чата ещё нет, расход идёт на клиента.
        let meter = match at.key {
            (0, client) => Meter::client(store, Some(client).filter(|id| *id > 0)),
            (chat, _) => Meter::chat(store, chat),
        };
        let asked = RUNTIME.spawn(async move {
            let said = match Llm::of(model.as_ref(), &meter) {
                Ok(llm) => llm.transcribe(&wav).await,
                Err(error) => Err(error),
            };
            (said, wav)
        });
        cx.spawn_in(window, async move |view, cx| {
            let answered = asked.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if !matches!(view.voice, Some(Voice::Reading { id: now, .. }) if now == id) {
                    return;
                }
                view.voice = None;
                view.close_warning = None;
                match answered {
                    Ok((Ok(said), _)) => view.put_said(&said, at, window, cx),
                    Ok((Err(error), wav)) => {
                        let needs_settings = error.needs_settings();
                        view.fail_voice(Some(wav), error.to_string(), needs_settings, at, cx);
                    }
                    Err(_) => view.notice = Some("Запись не разобралась: скажите ещё раз".into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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
        // Сначала в черновик, потом в поле: не записанный текст не пропадёт вместе с полем.
        let is_here = at.key == self.draft_key();
        let typed = is_here.then(|| self.composer.read(cx).value().to_string());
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
                let end = input.text().len();
                input.set_selected_range(end..end, cx);
            });
        }
    }

    fn save_said(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((at, said)) = self.unsaved.remove(&self.draft_key()) {
            self.put_said(&said, at, window, cx);
        }
        cx.notify();
    }

    pub fn cancel_voice(&mut self, cx: &mut Context<Self>) {
        // Отправленный запрос уже не отменить, и его текст оплачен.
        if self.is_recording() {
            self.voice = None;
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
        match self.troubles.remove(&self.draft_key()) {
            Some(Trouble { wav: Some(wav), at, .. }) => self.read_voice(wav, at, window, cx),
            _ => cx.notify(),
        }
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
        match self.voice_here() {
            Some(Voice::Recording { since, .. }) => row
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(c.bad)
                        .child(ui::text(clock(since.elapsed().as_millis() as u64))),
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
                ),
            Some(Voice::Reading { .. }) => row.child(
                div().size(px(32.0)).flex().items_center().justify_center().child(ui::spinner(16.0, cx)),
            ),
            _ => row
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
                        .on_click(|_, _, cx| crate::settings::open(cx)),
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
