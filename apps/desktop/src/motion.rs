use gpui::App;
#[cfg(target_os = "linux")]
use gpui::AppContext;

/// «Уменьшить движение» из настроек системы: сама GPUI её не спрашивает.
#[cfg(target_os = "linux")]
pub fn follow_system(cx: &mut App) {
    let asked = cx.background_spawn(is_reduced());
    cx.spawn(async move |cx| {
        let is_reduced = asked.await;
        cx.update(|cx| cx.set_reduce_motion(is_reduced));
    })
    .detach();
}

#[cfg(target_os = "linux")]
async fn is_reduced() -> bool {
    use ashpd::desktop::settings::{ReducedMotion, Settings};

    let Ok(settings) = Settings::new().await else { return false };
    if matches!(settings.reduced_motion().await, Ok(ReducedMotion::ReducedMotion)) {
        return true;
    }
    // Старый портал GNOME знает только этот ключ.
    settings.read::<bool>("org.gnome.desktop.interface", "enable-animations").await.is_ok_and(|on| !on)
}

#[cfg(target_os = "macos")]
pub fn follow_system(cx: &mut App) {
    let system = objc2_app_kit::NSWorkspace::sharedWorkspace();
    cx.set_reduce_motion(system.accessibilityDisplayShouldReduceMotion());
}
