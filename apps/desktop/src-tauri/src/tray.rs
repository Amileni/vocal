//! The icon in the Windows notification area (decision D19): a click shows the window; its
//! menu has Open, Mute, Deafen and Quit; a dot while a mention is unread.

use std::sync::Arc;

use tauri::image::Image;
use tauri::menu::{IsMenuItem, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::background::TrayAction;
use crate::{Core, EVENT};

const TRAY_ID: &str = "main";

fn icon(dot: bool) -> tauri::Result<Image<'static>> {
    if dot {
        Image::from_bytes(include_bytes!("../icons/tray-dot.png"))
    } else {
        Image::from_bytes(include_bytes!("../icons/tray.png"))
    }
}

pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let items = TrayAction::ALL
        .iter()
        .map(|a| MenuItem::with_id(app, a.id(), a.label(), true, None::<&str>))
        .collect::<tauri::Result<Vec<_>>>()?;
    let refs: Vec<&dyn IsMenuItem<R>> = items.iter().map(|i| i as &dyn IsMenuItem<R>).collect();
    let menu = Menu::with_items(app, &refs)?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon(false)?)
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
            tauri::async_runtime::spawn(async move {
                if let Err(error) = core.tray_action(action).await {
                    tracing::info!(%error, "menu action not done");
                }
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

/// Shows or hides the dot, from the unread mentions.
pub fn refresh_dot<R: Runtime>(app: &AppHandle<R>) {
    let dot = app
        .try_state::<Arc<Core>>()
        .is_some_and(|core| core.attention().has_dot());
    if let Some(tray) = app.tray_by_id(TRAY_ID)
        && let Ok(image) = icon(dot)
    {
        let _ = tray.set_icon(Some(image));
    }
}
