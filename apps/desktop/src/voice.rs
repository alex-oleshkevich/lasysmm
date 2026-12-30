use std::time::Instant;

use gpui::{AnyElement, Context, Window, div, prelude::*, px};
use gpui_component::input::RopeExt;
use lasysmm_core::RUNTIME;
use lasysmm_core::llm::{Llm, LlmError};
use lasysmm_core::voice::Recorder;

use crate::app::{Place, Tab, Workspace};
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

pub enum Voice {
    Recording {
        recorder: Recorder,
        since: Instant,
        at: Target,
    },
    Reading {
        at: Target,
    },
    Failed {
        /// Запись остаётся, чтобы не диктовать заново.
        wav: Option<Vec<u8>>,
        text: String,
        needs_settings: bool,
        at: Target,
    },
}

impl Voice {
    fn at(&self) -> Target {
        match self {
            Self::Recording { at, .. } | Self::Reading { at } | Self::Failed { at, .. } => *at,
        }
    }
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
        matches!(self.voice_here(), Some(Voice::Recording { .. } | Voice::Reading { .. }))
    }

    pub fn is_recording(&self) -> bool {
        matches!(self.voice, Some(Voice::Recording { .. }))
    }

    pub fn dictate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        match self.voice {
            Some(Voice::Recording { .. }) => return self.finish_voice(window, cx),
            Some(Voice::Reading { .. }) => {
                self.notice = Some("Прежняя запись ещё разбирается".into());
                return cx.notify();
            }
            _ => {}
        }
        let at = self.target();
        let failed = |text: String, needs_settings| Voice::Failed { wav: None, text, needs_settings, at };
        self.voice = Some(if hub(cx).settings.voice.is_none() {
            failed("Не выбрана модель для голоса".into(), true)
        } else {
            match Recorder::start() {
                Ok(recorder) => Voice::Recording { recorder, since: Instant::now(), at },
                Err(error) => failed(error.to_string(), false),
            }
        });
        cx.notify();
    }

    /// Ушли из черновика или запись дошла до предела: она заканчивается сама.
    pub fn watch_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Voice::Recording { recorder, at, .. }) = &self.voice else { return };
        // Нового клиента бросили вместе с набранным: платить за запись незачем.
        if at.fresh == 0 && at.attempt != self.attempt {
            return self.cancel_voice(cx);
        }
        let is_away = at.key != self.draft_key() || self.tab != Tab::Work || self.place == Place::Library;
        if is_away || recorder.is_full() {
            self.finish_voice(window, cx);
        }
    }

    fn finish_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Voice::Recording { recorder, at, .. }) = self.voice.take() else { return };
        match recorder.finish() {
            Ok(wav) => self.read_voice(wav, at, window, cx),
            Err(error) => {
                let text = error.to_string();
                self.voice = Some(Voice::Failed { wav: None, text, needs_settings: false, at });
            }
        }
        cx.notify();
    }

    /// Платный запрос: уходит один раз, повтор только по кнопке.
    fn read_voice(&mut self, wav: Vec<u8>, at: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.voice = Some(Voice::Reading { at });
        let model = hub(cx).settings.voice.clone();
        let asked = RUNTIME.spawn(async move {
            let said = match Llm::of(model.as_ref()) {
                Ok(llm) => llm.transcribe(&wav).await,
                Err(error) => Err(error),
            };
            (said, wav)
        });
        cx.spawn_in(window, async move |view, cx| {
            let answered = asked.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.voice = None;
                match answered {
                    Ok((Ok(said), _)) => view.put_said(&said, at, window, cx),
                    Ok((Err(error), wav)) => {
                        let needs_settings = error.needs_settings();
                        let text = error.to_string();
                        view.voice = Some(Voice::Failed { wav: Some(wav), text, needs_settings, at });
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
        if said.is_empty() {
            let text = LlmError::Unheard.to_string();
            self.voice = Some(Voice::Failed { wav: None, text, needs_settings: false, at });
            return;
        }
        // Нового клиента, которому диктовали, уже бросили.
        if at.fresh == 0 && at.attempt != self.attempt {
            return;
        }
        let join = |before: &str| {
            let before = before.trim_end();
            if before.is_empty() { said.to_owned() } else { format!("{before} {said}") }
        };
        if at.key != self.draft_key() {
            return self.edit_draft_of(at.place, at.fresh, cx, |draft| draft.text = join(&draft.text));
        }
        let text = join(&self.composer.read(cx).value());
        self.composer.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            let end = input.text().offset_to_position(input.text().len());
            input.set_cursor_position(end, window, cx);
            input.focus(window, cx);
        });
        self.keep_text(cx);
    }

    pub fn cancel_voice(&mut self, cx: &mut Context<Self>) {
        // Отправленный запрос уже не отменить, и его текст оплачен.
        if !matches!(self.voice, Some(Voice::Reading { .. })) {
            self.voice = None;
            cx.notify();
        }
    }

    fn retry_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.voice.take() {
            Some(Voice::Failed { wav: Some(wav), at, .. }) => self.read_voice(wav, at, window, cx),
            other => self.voice = other,
        }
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
                        .child(clock(since.elapsed().as_millis() as u64)),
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
        let Some(Voice::Failed { wav, text, needs_settings, .. }) = self.voice_here() else { return None };
        let c = colors(cx);
        let (text, has_wav, needs_settings) = (text.clone(), wav.is_some(), *needs_settings);
        let card = div()
            .p(px(10.0))
            .rounded(px(12.0))
            .bg(c.bad_soft)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().text_color(c.bad).child(text))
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
            .child(
                ui::icon_button("voice-dismiss", "close", "Убрать", cx)
                    .on_click(cx.listener(|view, _, _, cx| view.cancel_voice(cx))),
            );
        Some(card.into_any_element())
    }
}
