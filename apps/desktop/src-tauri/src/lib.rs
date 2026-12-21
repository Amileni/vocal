//! vocal desktop application: a thin Tauri interface over `vocal-client-core`.
//!
//! The webview never opens network connections; it calls the commands below and listens to
//! one event stream, [`EVENT`].

mod about;
pub mod background;
mod commands;
pub mod links;
pub mod ptt;
pub mod settings;
mod tokens;
mod tray;
mod updates;
mod view;

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_notification::NotificationExt as _;

use background::{CloseOutcome, Launch};

use settings::{AudioSettings, PersonVolume, Settings};

pub use about::{About, about_info};
pub use commands::{
    AudioDevices, AudioPair, ChannelView, CommandError, ConnectRequest, Core, DeviceLists, Emit,
    Invite, MemberView, UiEvent,
};
pub use tokens::{MemoryStore, TokenStore};

/// Name of the event that carries every [`UiEvent`].
pub const EVENT: &str = "vocal:event";

/// The system's default devices (Windows only; elsewhere the call has no sound).
struct DefaultDevices;

impl AudioDevices for DefaultDevices {
    #[cfg(windows)]
    fn open(&self, settings: &AudioSettings) -> AudioPair {
        use vocal_audio::{DeviceCapture, DevicePlayback};
        AudioPair {
            capture: Some(Box::new(DeviceCapture::new(settings.device_options()))),
            playback: Some(Box::new(DevicePlayback::new(settings.device_options()))),
        }
    }

    #[cfg(not(windows))]
    fn open(&self, _settings: &AudioSettings) -> AudioPair {
        AudioPair::default()
    }

    fn list(&self, settings: &AudioSettings) -> DeviceLists {
        use vocal_audio::DeviceKind;
        let devices = match vocal_audio::list_devices(settings.device_options().backend) {
            Ok(devices) => devices,
            Err(error) => {
                tracing::debug!(%error, "no device list");
                return DeviceLists::default();
            }
        };
        let names = |kind| {
            devices
                .iter()
                .filter(|d| d.kind == kind)
                .map(|d| d.name.clone())
                .collect()
        };
        DeviceLists {
            inputs: names(DeviceKind::Input),
            outputs: names(DeviceKind::Output),
        }
    }
}

fn token_store() -> Arc<dyn TokenStore> {
    #[cfg(windows)]
    {
        Arc::new(tokens::KeyringStore)
    }
    #[cfg(not(windows))]
    {
        Arc::new(MemoryStore::default())
    }
}

#[tauri::command]
async fn connect(core: State<'_, Arc<Core>>, request: ConnectRequest) -> Result<u32, CommandError> {
    core.connect(request).await
}

#[tauri::command]
async fn disconnect(core: State<'_, Arc<Core>>) -> Result<(), CommandError> {
    core.disconnect().await;
    Ok(())
}

#[tauri::command]
async fn join(core: State<'_, Arc<Core>>, channel_id: u64) -> Result<(), CommandError> {
    core.join(channel_id).await
}

#[tauri::command]
async fn leave(core: State<'_, Arc<Core>>) -> Result<(), CommandError> {
    core.leave().await
}

#[tauri::command]
async fn set_voice_state(
    core: State<'_, Arc<Core>>,
    muted: bool,
    deafened: bool,
) -> Result<(), CommandError> {
    core.set_voice_state(muted, deafened).await
}

#[tauri::command]
async fn create_invite(core: State<'_, Arc<Core>>) -> Result<Invite, CommandError> {
    core.create_invite().await
}

#[tauri::command]
async fn check_update(
    app: AppHandle,
    pending: State<'_, updates::Pending>,
) -> Result<Option<updates::UpdateInfo>, CommandError> {
    updates::check(&app, &pending).await
}

#[tauri::command]
async fn install_update(
    app: AppHandle,
    pending: State<'_, updates::Pending>,
) -> Result<(), CommandError> {
    updates::install(&app, &pending).await
}

/// The `vocal://` link the application was opened with, once, compared with the last sign-in
/// now: at startup the link arrives before the settings are loaded.
#[tauri::command]
fn take_open_link(
    core: State<'_, Arc<Core>>,
    pending: State<'_, links::Pending>,
) -> Option<links::LinkOutcome> {
    let saved = core.settings();
    pending.take(&saved.server, &saved.fingerprint)
}

/// Hands the first valid `vocal://connect` link of `urls` to the sign-in form.
fn open_links<'a>(app: &AppHandle, urls: impl IntoIterator<Item = &'a str>) {
    let Some(link) = urls.into_iter().find_map(links::parse) else {
        return;
    };
    let connected = app
        .try_state::<Arc<Core>>()
        .is_some_and(|core| core.is_connected());
    if connected {
        // The sign-in form is not shown, and a link kept for later would fill it hours later
        // without context.
        tracing::info!("vocal:// link ignored: already signed in");
    } else if let Some(pending) = app.try_state::<links::Pending>() {
        pending.put(link);
        let _ = app.emit(links::EVENT, ());
    }
    tray::show_main(app);
}

#[tauri::command]
fn about() -> About {
    about_info()
}

#[tauri::command]
fn get_settings(core: State<'_, Arc<Core>>) -> Settings {
    core.settings()
}

/// Runs `f` off the main thread: it may open devices or write the settings file.
async fn blocking<T: Send + 'static>(
    core: &Arc<Core>,
    f: impl FnOnce(&Core) -> Result<T, CommandError> + Send + 'static,
) -> Result<T, CommandError> {
    let core = core.clone();
    tokio::task::spawn_blocking(move || f(&core))
        .await
        .map_err(|e| CommandError::Failed(e.to_string()))?
}

#[tauri::command]
async fn update_settings(
    app: AppHandle,
    core: State<'_, Arc<Core>>,
    settings: Settings,
) -> Result<(), CommandError> {
    let start_with_windows = settings.start_with_windows;
    let before = core.settings().start_with_windows;
    blocking(core.inner(), move |core| core.update_settings(settings)).await?;
    if start_with_windows != before {
        set_autostart(&app, start_with_windows)?;
    }
    Ok(())
}

/// Adds or removes the "Start with Windows" entry, which passes `--hidden`.
fn set_autostart(app: &AppHandle, enabled: bool) -> Result<(), CommandError> {
    let launcher = app.autolaunch();
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    result.map_err(|e| CommandError::Failed(format!("cannot change the start with Windows: {e}")))
}

/// Matches the setting and the "Start with Windows" entry at start. Windows is followed when
/// it turned the entry off (the Startup tab of the Task Manager, a cleaner): the setting goes
/// off too. An entry left on while the setting is off is removed.
fn sync_autostart(app: &AppHandle, core: &Core) {
    let wanted = core.settings().start_with_windows;
    let enabled = match app.autolaunch().is_enabled() {
        Ok(enabled) => enabled,
        Err(error) => {
            tracing::info!(%error, "cannot read the start with Windows entry");
            return;
        }
    };
    match background::reconcile_autostart(wanted, enabled) {
        background::AutostartFix::None => {}
        background::AutostartFix::SettingOff => core.set_start_with_windows(false),
        background::AutostartFix::RemoveEntry => {
            if let Err(error) = set_autostart(app, false) {
                tracing::warn!(%error, "cannot remove the start with Windows entry");
            }
        }
    }
}

/// The full state, for a window shown after events it may have missed.
#[tauri::command]
fn current_view(core: State<'_, Arc<Core>>) -> Option<UiEvent> {
    core.current_view()
}

/// The unread mentions were seen: the dot of the notification area icon goes away.
#[tauri::command]
fn mentions_read(app: AppHandle, core: State<'_, Arc<Core>>) {
    core.attention().clear();
    tray::refresh_dot(&app);
}

/// What the close button does (decision D19).
fn on_close_requested(window: &tauri::Window, api: &tauri::CloseRequestApi) {
    let app = window.app_handle();
    let Some(core) = app.try_state::<Arc<Core>>() else {
        return;
    };
    api.prevent_close();
    match background::on_close(&core.settings()) {
        CloseOutcome::Quit => tray::quit(app),
        CloseOutcome::Hide { notify } => {
            let _ = window.hide();
            if notify {
                let shown = app
                    .notification()
                    .builder()
                    .title("vocal is still running")
                    .body("It stays in the notification area. Use Quit in its menu to close it.")
                    .show();
                if let Err(error) = shown {
                    tracing::info!(%error, "cannot show the notification");
                }
                core.background_notice_shown();
            }
        }
    }
}

#[tauri::command]
async fn set_volume(
    core: State<'_, Arc<Core>>,
    user_id: u64,
    volume: PersonVolume,
) -> Result<(), CommandError> {
    blocking(core.inner(), move |core| core.set_volume(user_id, volume)).await
}

#[tauri::command]
async fn list_devices(core: State<'_, Arc<Core>>) -> Result<DeviceLists, CommandError> {
    blocking(core.inner(), |core| Ok(core.devices())).await
}

/// Waits up to 10 s for the next key or side mouse button; `None` if nothing was pressed.
#[tauri::command]
async fn capture_ptt_key() -> Result<Option<String>, CommandError> {
    tokio::task::spawn_blocking(|| {
        let mut devices = ptt::Devices::open()
            .ok_or_else(|| CommandError::Failed("cannot read the keyboard and mouse".to_owned()))?;
        Ok(ptt::capture(&mut devices, std::time::Duration::from_secs(10)).map(|b| b.to_string()))
    })
    .await
    .map_err(|e| CommandError::Failed(e.to_string()))?
}

/// Starts the application; returns when it quits.
pub fn run() -> tauri::Result<()> {
    tauri::Builder::default()
        // First: a second start (a `vocal://` link while running) goes to this instance.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A second launch shows the running window, with or without a link.
            tray::show_main(app);
            open_links(app, args.iter().map(String::as_str));
        }))
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .app_name(background::AUTOSTART_NAME)
                .args([background::HIDDEN_ARG])
                .build(),
        )
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::Pending::default())
        .manage(links::Pending::default())
        .setup(|app| {
            use tauri_plugin_deep_link::DeepLinkExt;
            // Installed builds register the scheme in the installer; `tauri dev` does it here.
            #[cfg(all(debug_assertions, windows))]
            if let Err(error) = app.deep_link().register_all() {
                tracing::warn!(%error, "cannot register the vocal:// links");
            }
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                open_links(&handle, event.urls().iter().map(url::Url::as_str));
            });
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                open_links(app.handle(), urls.iter().map(url::Url::as_str));
            }
            let handle = app.handle().clone();
            let emit: Emit = Arc::new(move |event| {
                let _ = handle.emit(EVENT, event);
            });
            let settings_path = app
                .path()
                .app_data_dir()
                .ok()
                .map(|dir| dir.join(settings::FILE_NAME));
            let core = Arc::new(Core::new(
                token_store(),
                Arc::new(DefaultDevices),
                emit,
                settings_path,
            ));
            let target = core.clone();
            let watcher = ptt::Watcher::start(ptt::Devices::open, core.ptt_binding(), move |p| {
                target.set_ptt(p)
            })?;
            app.manage(watcher);
            app.manage(core.clone());
            tray::create(app.handle())?;
            sync_autostart(app.handle(), &core);
            let launch = Launch::from_args(std::env::args());
            if launch.shows_window() {
                tray::show_main(app.handle());
            }
            if launch.signs_in() {
                tauri::async_runtime::spawn(async move {
                    if let Err(error) = core.sign_in_saved().await {
                        tracing::info!(%error, "no sign-in at start");
                    }
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                on_close_requested(window, api);
            }
        })
        .invoke_handler(tauri::generate_handler![
            connect,
            disconnect,
            join,
            leave,
            set_voice_state,
            create_invite,
            check_update,
            install_update,
            about,
            take_open_link,
            get_settings,
            update_settings,
            set_volume,
            list_devices,
            capture_ptt_key,
            current_view,
            mentions_read
        ])
        .run(tauri::generate_context!())
}
