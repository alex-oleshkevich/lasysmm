use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use gpui::{App, Context, Entity, ObjectFit, Render, RenderImage, Window, div, img, prelude::*};
use image::{Frame as Picture, RgbaImage};
use lasysmm_core::media::{Frame, Player};

/// Отдельное представление: пока ролик играет, перерисовывается только кадр.
pub struct PlayerView {
    player: Player,
    picture: Option<Arc<RenderImage>>,
    /// На экране ещё кадр прежнего ролика.
    is_borrowed: bool,
    is_ticking: bool,
}

impl PlayerView {
    /// `before` держится на экране до первого кадра нового ролика. Нет ни одного — убирается.
    pub fn open(
        path: &Path,
        before: Option<Arc<RenderImage>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let player = Player::open(path, 960)?;
        Ok(cx.new(|cx| {
            let is_borrowed = before.is_some();
            let mut view = Self { player, picture: before, is_borrowed, is_ticking: false };
            view.start_ticking(window, cx);
            view
        }))
    }

    pub fn picture(&self) -> Option<Arc<RenderImage>> {
        self.picture.clone()
    }

    pub fn position_ms(&self) -> u64 {
        self.player.position_ms()
    }

    pub fn duration_ms(&self) -> u64 {
        self.player.info.duration_ms
    }

    pub fn is_playing(&self) -> bool {
        self.player.is_playing()
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.player.is_playing() {
            self.player.pause();
        } else if let Err(error) = self.player.play() {
            tracing::warn!(error = format!("{error:#}"), "ролик не играет");
        }
        self.start_ticking(window, cx);
        cx.notify();
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        self.player.pause();
        cx.notify();
    }

    pub fn seek(&mut self, ms: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.player.seek(ms);
        self.start_ticking(window, cx);
        cx.notify();
    }

    fn start_ticking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.is_ticking, true) {
            cx.on_next_frame(window, Self::tick);
        }
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_playing = self.player.is_playing();
        let (frame, goes_on) = self.player.tick();
        let picture = frame.and_then(picture);
        if picture.is_some() || (self.is_borrowed && !goes_on) {
            self.is_borrowed = false;
            // Старый кадр остаётся в видеопамяти, пока его не отдать явно.
            if let Some(old) = std::mem::replace(&mut self.picture, picture) {
                cx.drop_image(old, Some(window));
            }
            cx.notify();
        } else if was_playing != self.player.is_playing() {
            cx.notify();
        }
        self.is_ticking = goes_on;
        if goes_on {
            cx.on_next_frame(window, Self::tick);
        }
    }
}

// GPUI читает байты как BGRA, что бы ни говорил тип буфера.
fn picture(frame: Frame) -> Option<Arc<RenderImage>> {
    let buffer = RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![Picture::new(buffer)])))
}

impl Render for PlayerView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(gpui::black()).children(
            self.picture.clone().map(|picture| img(picture).size_full().object_fit(ObjectFit::Fill)),
        )
    }
}
