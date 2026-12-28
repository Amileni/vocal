//! The icon in the Windows notification area (decision D19 of phase 3): it shows the user's own
//! voice state, moves while the microphone is transmitted, and has a dot while a mention is
//! unread. A click shows the window; its menu has Open, Mute, Deafen and Quit.
//!
//! One thread sets the icon. It sleeps until [`refresh`] is called, except while the icon
//! moves. What to show is decided in [`TrayModel`].

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::background::{TRAY_FRAME, TrayAction, TrayLook, TrayModel, TrayShown, TrayState};
use crate::{Core, EVENT};

const TRAY_ID: &str = "main";

/// Wakes the icon's thread.
struct Refresh(Mutex<Sender<()>>);

/// The menu's Mute and Deafen.
struct Toggles<R: Runtime> {
    mute: CheckMenuItem<R>,
    deafen: CheckMenuItem<R>,
}

fn picture(look: TrayLook) -> &'static [u8] {
    match look {
        TrayLook::Idle => include_bytes!("../icons/tray-idle.png"),
        // Light, green, bright green, green.
        TrayLook::InVoice | TrayLook::Speaking { frame: 0 } => {
            include_bytes!("../icons/tray-voice.png")
        }
        TrayLook::Speaking { frame: 2 } => include_bytes!("../icons/tray-speaking-2.png"),
        TrayLook::Speaking { .. } => include_bytes!("../icons/tray-speaking-1.png"),
        TrayLook::Muted => include_bytes!("../icons/tray-muted.png"),
        TrayLook::Deafened => include_bytes!("../icons/tray-deafened.png"),
    }
}

/// The picture of `look`, with the dot of an unread mention over it.
fn icon(look: TrayLook, dot: bool) -> tauri::Result<Image<'static>> {
    let picture = Image::from_bytes(picture(look))?;
    if !dot {
        return Ok(picture);
    }
    let dot = Image::from_bytes(include_bytes!("../icons/tray-dot.png"))?;
    let (width, height) = (picture.width(), picture.height());
    let pixels = over(picture.rgba(), dot.rgba());
    Ok(Image::new_owned(pixels, width, height))
}

/// Paints `top` over `bottom`: RGBA pictures of the same size, alpha not premultiplied.
fn over(bottom: &[u8], top: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bottom.len());
    for (below, above) in bottom.as_chunks::<4>().0.iter().zip(top.as_chunks::<4>().0) {
        let (a, b) = (u32::from(above[3]), u32::from(below[3]));
        // The share of each, in 255ths of 255.
        let (from_top, from_bottom) = (a * 255, b * (255 - a));
        let total = from_top + from_bottom;
        for channel in 0..3 {
            let sum =
                u32::from(above[channel]) * from_top + u32::from(below[channel]) * from_bottom;
            let value = (sum + total / 2).checked_div(total).unwrap_or(0);
            out.push(u8::try_from(value).unwrap_or(u8::MAX));
        }
        out.push(u8::try_from((total + 127) / 255).unwrap_or(u8::MAX));
    }
    out
}

pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let item = |a: TrayAction| MenuItem::with_id(app, a.id(), a.label(), true, None::<&str>);
    let toggle =
        |a: TrayAction| CheckMenuItem::with_id(app, a.id(), a.label(), false, false, None::<&str>);
    let toggles = Toggles {
        mute: toggle(TrayAction::Mute)?,
        deafen: toggle(TrayAction::Deafen)?,
    };
    let menu = Menu::with_items(
        app,
        &[
            &item(TrayAction::Open)?,
            &PredefinedMenuItem::separator(app)?,
            &toggles.mute,
            &toggles.deafen,
            &PredefinedMenuItem::separator(app)?,
            &item(TrayAction::Quit)?,
        ],
    )?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon(TrayLook::Idle, false)?)
        .tooltip("vocal")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            if let Some(action) = TrayAction::from_id(event.id().as_ref()) {
                run(app, action);
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    let (sender, wakes) = channel();
    app.manage(Refresh(Mutex::new(sender)));
    let handle = app.clone();
    std::thread::Builder::new()
        .name("vocal-tray".to_owned())
        .spawn(move || follow(&handle, &toggles, &wakes))?;
    refresh(app);
    Ok(())
}

/// What the icon shows may have changed. Never blocks.
pub fn refresh<R: Runtime>(app: &AppHandle<R>) {
    if let Some(refresh) = app.try_state::<Refresh>() {
        let sender = refresh.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = sender.send(());
    }
}

/// Keeps the icon up to date until the application ends.
fn follow<R: Runtime>(app: &AppHandle<R>, toggles: &Toggles<R>, wakes: &Receiver<()>) {
    let mut model = TrayModel::default();
    let mut shown: Option<TrayShown> = None;
    let mut next_frame = Instant::now();
    loop {
        let step = if model.is_moving() {
            match wakes.recv_timeout(next_frame.saturating_duration_since(Instant::now())) {
                Ok(()) => false,
                Err(RecvTimeoutError::Timeout) => true,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else if wakes.recv().is_ok() {
            false
        } else {
            return;
        };
        while wakes.try_recv().is_ok() {}
        let (state, dot, animated) = match app.try_state::<Arc<Core>>() {
            Some(core) => (
                core.tray_state(),
                core.attention().has_dot(),
                core.settings().short_transitions,
            ),
            None => (TrayState::default(), false, false),
        };
        let was_moving = model.is_moving();
        let now = model.update(&state, dot, animated, step);
        if step || !was_moving {
            next_frame = Instant::now() + TRAY_FRAME;
        }
        if let Err(error) = show(app, toggles, shown.as_ref(), &now) {
            tracing::debug!(%error, "cannot change the notification area icon");
        }
        shown = Some(now);
    }
}

/// Changes only what differs from `before`.
fn show<R: Runtime>(
    app: &AppHandle<R>,
    toggles: &Toggles<R>,
    before: Option<&TrayShown>,
    now: &TrayShown,
) -> tauri::Result<()> {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return Ok(());
    };
    if before.is_none_or(|b| (b.look, b.dot) != (now.look, now.dot)) {
        tray.set_icon(Some(icon(now.look, now.dot)?))?;
    }
    if before.is_none_or(|b| b.tooltip != now.tooltip) {
        tray.set_tooltip(Some(&now.tooltip))?;
    }
    for (item, ticked) in [(&toggles.mute, now.muted), (&toggles.deafen, now.deafened)] {
        if before.is_none_or(|b| b.connected != now.connected) {
            item.set_enabled(now.connected)?;
        }
        // Read from the item: a click ticks it before the server has answered, or refused.
        if item.is_checked()? != ticked {
            item.set_checked(ticked)?;
        }
    }
    Ok(())
}

fn run<R: Runtime>(app: &AppHandle<R>, action: TrayAction) {
    match action {
        TrayAction::Open => show_main(app),
        TrayAction::Quit => quit(app),
        TrayAction::Mute | TrayAction::Deafen => {
            let Some(core) = app.try_state::<Arc<Core>>().map(|c| c.inner().clone()) else {
                return;
            };
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = core.tray_action(action).await {
                    tracing::info!(%error, "menu action not done");
                }
                refresh(&app);
            });
        }
    }
}

/// Shows the main window, with the current state: a hidden webview may have missed events.
pub fn show_main<R: Runtime>(app: &AppHandle<R>) {
    if let Some(core) = app.try_state::<Arc<Core>>()
        && let Some(view) = core.current_view()
    {
        let _ = app.emit(EVENT, view);
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Leaves voice, disconnects cleanly, then exits.
pub fn quit<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(core) = app.try_state::<Arc<Core>>().map(|c| c.inner().clone()) {
            core.disconnect().await;
        }
        app.exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::background::TRAY_FRAMES;

    #[test]
    fn every_picture_loads_with_the_dot_over_it() {
        let frames = (0..TRAY_FRAMES).map(|frame| TrayLook::Speaking { frame });
        let still = [
            TrayLook::Idle,
            TrayLook::InVoice,
            TrayLook::Muted,
            TrayLook::Deafened,
        ];
        for look in still.into_iter().chain(frames) {
            let (plain, dotted) = (icon(look, false).unwrap(), icon(look, true).unwrap());
            assert_eq!((plain.width(), plain.height()), (32, 32), "{look:?}");
            let pixel = |image: &Image<'_>, x: usize, y: usize| {
                image.rgba()[(y * 32 + x) * 4..][..4].to_vec()
            };
            // Opaque in the top right corner, and nothing changes at the bottom left.
            assert_eq!(pixel(&dotted, 24, 7)[3], 255, "{look:?}");
            assert_ne!(pixel(&dotted, 24, 7), pixel(&plain, 24, 7), "{look:?}");
            assert_eq!(pixel(&dotted, 6, 24), pixel(&plain, 6, 24), "{look:?}");
        }
    }

    #[test]
    fn over_blends_by_alpha() {
        let red = [255, 0, 0, 255];
        assert_eq!(over(&red, &[0, 0, 255, 0]), red);
        assert_eq!(over(&red, &[0, 0, 255, 255]), [0, 0, 255, 255]);
        assert_eq!(over(&red, &[0, 0, 255, 128]), [127, 0, 128, 255]);
        assert_eq!(over(&[0; 4], &[10, 20, 30, 40]), [10, 20, 30, 40]);
        assert_eq!(over(&[0; 4], &[0; 4]), [0; 4]);
    }
}
