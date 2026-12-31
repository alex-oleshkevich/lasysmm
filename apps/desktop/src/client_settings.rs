use gpui::{AnyElement, Context, Entity, FontWeight, Subscription, Window, div, prelude::*, px};
use gpui_component::input::{InputEvent, Textarea, TextareaState};

use crate::app::Workspace;
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

/// Поле указаний того клиента, чей экран открыт.
pub struct Instructions {
    client_id: i64,
    input: Entity<TextareaState>,
    /// Живёт здесь, а не в общем notice: тот стирают другие экраны.
    error: Option<String>,
    _listen: Subscription,
}

impl Workspace {
    pub fn instructions_field(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Instructions> {
        let client = self.client.as_ref()?;
        let (client_id, text) = (client.id, client.instructions.clone());
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                // Выше поле не растёт и прокручивается само: страница за курсором не следит.
                .auto_grow(8, 14)
                .placeholder("Например: писать на «вы», без эмодзи, цену только в первом комментарии")
                .default_value(text)
        });
        let listen = cx.subscribe(&input, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.keep_instructions(cx);
            }
        });
        Some(Instructions { client_id, input, error: None, _listen: listen })
    }

    /// `false` — не записалось: уходить с экрана нельзя, набранное пропадёт.
    pub fn keep_instructions(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(field) = &mut self.instructions else { return true };
        let (id, text) = (field.client_id, field.input.read(cx).value().to_string());
        let store = hub(cx).store.clone();
        let saved = if store.client(id).is_ok_and(|client| client.instructions == text) {
            Ok(())
        } else {
            store.edit_client(id, |client| client.instructions = text)
        };
        match saved {
            Ok(()) => {
                // Запись снова работает: прежняя ошибка и согласие закрыться без правки больше не в силе.
                if field.error.take().is_some() {
                    self.close_warning = None;
                    self.is_closing = false;
                    cx.notify();
                }
                true
            }
            Err(error) => {
                field.error = Some(format!("Указания не сохранились: {error}"));
                cx.notify();
                false
            }
        }
    }

    pub fn client_settings_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let column = div()
            .w_full()
            .max_w(px(728.0))
            .px(px(24.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(ui::text("Указания агенту")))
            .children(self.instructions.as_ref().map(|field| {
                Textarea::new(&field.input)
                    .aria_label("Указания агенту")
                    .text_size(px(15.0))
                    .line_height(px(25.0))
            }))
            .child(div().text_color(c.dim).child(ui::text(
                "Добавляются после правил приложения и действуют во всех чатах этого клиента. Агент их не меняет.",
            )))
            .children(
                [self.instructions.as_ref().and_then(|field| field.error.clone()), self.notice.clone()]
                    .into_iter()
                    .flatten()
                    .map(|error| div().text_color(c.bad).child(ui::text(error))),
            );
        div()
            .id("client-settings")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(48.0))
            .pb(px(60.0))
            .text_color(c.ink)
            .child(column)
            .into_any_element()
    }
}
