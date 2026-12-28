//! vocal desktop application: a thin Tauri interface over `vocal-client-core`.
//!
//! The webview never opens network connections; it calls the commands below and listens to
//! one event stream, [`EVENT`].

mod about;
pub mod background;
pub mod chat;
mod commands;
pub mod glass;
pub mod links;
pub mod profiles;
pub mod ptt;
pub mod settings;
pub mod shortcuts;
pub mod sounds;
mod tokens;
mod tray;
mod updates;
mod view;
mod wallpaper;

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_notification::NotificationExt as _;
use zeroize::Zeroizing;

use background::{CloseOutcome, Launch};

use shortcuts::GlobalAction;

use settings::{AudioSettings, PersonVolume, Settings};

pub use about::{About, about_info};
pub use chat::ChatStatus;
pub use commands::{
    AudioDevices, AudioPair, ChannelView, ChatPasswordStatus, ChatPasswordView, CommandError,
    ConnectRequest, Core, DeviceLists, Emit, Invite, KickScope, MemberView, UiEvent,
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

    #[cfg(windows)]
    fn open_playback(
        &self,
        settings: &AudioSettings,
    ) -> Option<Box<dyn vocal_audio::PlaybackBackend>> {
        let options = vocal_audio::DeviceOptions {
            exclusive: false,
            ..settings.device_options()
        };
        Some(Box::new(vocal_audio::DevicePlayback::new(options)))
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
async fn kick(
    core: State<'_, Arc<Core>>,
    session_id: u32,
    scope: KickScope,
) -> Result<(), CommandError> {
    core.kick(session_id, scope).await
}

#[tauri::command]
async fn create_channel(
    core: State<'_, Arc<Core>>,
    parent_id: u64,
    name: String,
    profile: String,
    bitrate_kbps: u32,
) -> Result<(), CommandError> {
    core.create_channel(parent_id, &name, &profile, bitrate_kbps)
        .await
}

#[tauri::command]
async fn update_channel(
    core: State<'_, Arc<Core>>,
    channel_id: u64,
    name: String,
    profile: String,
    bitrate_kbps: u32,
) -> Result<(), CommandError> {
    core.update_channel(channel_id, &name, &profile, bitrate_kbps)
        .await
}

#[tauri::command]
async fn delete_channel(core: State<'_, Arc<Core>>, channel_id: u64) -> Result<(), CommandError> {
    core.delete_channel(channel_id).await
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
    let before = core.settings();
    let after = settings.clone();
    blocking(core.inner(), move |core| core.update_settings(settings)).await?;
    glass::changed(&app, &before, &after);
    tray::refresh(&app);
    if start_with_windows != before.start_with_windows {
        set_autostart(&app, start_with_windows)?;
    }
    Ok(())
}

/// The glass of the window's frame.
#[tauri::command]
fn glass(core: State<'_, Arc<Core>>) -> glass::Glass {
    glass::current(&core.settings())
}

/// The desktop wallpaper, for a blurred glass.
#[tauri::command(async)]
fn wallpaper(app: AppHandle) -> Result<wallpaper::Wallpaper, CommandError> {
    let dir = app
        .path()
        .data_dir()
        .map_err(|e| CommandError::Failed(e.to_string()))?;
    Ok(wallpaper::current(&dir))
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
    tray::refresh(&app);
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

/// Plays the sounds of one switch of the settings.
#[tauri::command]
fn preview_sound(core: State<'_, Arc<Core>>, cue: sounds::Cue) {
    core.preview_sound(cue);
}

/// Waits up to 10 s for the next shortcut pressed anywhere; `None` if nothing came or after
/// Escape. Meanwhile no shortcut acts.
#[tauri::command]
async fn capture_shortcut(
    core: State<'_, Arc<Core>>,
    push_to_talk: bool,
) -> Result<Option<String>, CommandError> {
    let watched = core.watched_shortcuts();
    tokio::task::spawn_blocking(move || {
        let mut devices = ptt::Devices::open()
            .ok_or_else(|| CommandError::Failed("cannot read the keyboard and mouse".to_owned()))?;
        watched.pause();
        let combo = shortcuts::capture(&mut devices, push_to_talk, shortcuts::CAPTURE_TIMEOUT);
        watched.resume();
        Ok(combo.map(|c| c.to_string()))
    })
    .await
    .map_err(|e| CommandError::Failed(e.to_string()))?
}

/// The interface awaits a key for a shortcut of the window: no global one acts meanwhile.
#[tauri::command]
fn pause_shortcuts(core: State<'_, Arc<Core>>, paused: bool) {
    let watched = core.watched_shortcuts();
    if paused {
        watched.pause();
    } else {
        watched.resume();
    }
}

#[tauri::command]
async fn identity_create(core: State<'_, Arc<Core>>, password: String) -> Result<(), CommandError> {
    core.create_identity(&Zeroizing::new(password)).await
}

#[tauri::command]
async fn identity_unlock(core: State<'_, Arc<Core>>, password: String) -> Result<(), CommandError> {
    core.unlock_identity(&Zeroizing::new(password)).await
}

#[tauri::command]
async fn identity_recover(
    core: State<'_, Arc<Core>>,
    words: String,
    password: String,
) -> Result<(), CommandError> {
    core.recover_identity(&Zeroizing::new(words), &Zeroizing::new(password))
        .await
}

#[tauri::command]
async fn identity_reset(core: State<'_, Arc<Core>>, password: String) -> Result<(), CommandError> {
    core.reset_identity(&Zeroizing::new(password)).await
}

#[tauri::command]
async fn chat_password(
    core: State<'_, Arc<Core>>,
) -> Result<commands::ChatPasswordView, CommandError> {
    core.chat_password().await
}

#[tauri::command]
async fn change_chat_password(
    core: State<'_, Arc<Core>>,
    current: String,
    new: String,
) -> Result<(), CommandError> {
    core.change_chat_password(&Zeroizing::new(current), &Zeroizing::new(new))
        .await
}

#[tauri::command]
async fn account_devices(
    core: State<'_, Arc<Core>>,
) -> Result<Vec<commands::DeviceView>, CommandError> {
    core.account_devices().await
}

#[tauri::command]
async fn revoke_device(core: State<'_, Arc<Core>>, device_id: u64) -> Result<(), CommandError> {
    core.revoke_device(device_id).await
}

#[tauri::command]
async fn safety_code(
    core: State<'_, Arc<Core>>,
    user_id: u64,
) -> Result<Option<String>, CommandError> {
    core.safety_code(user_id).await
}

#[tauri::command]
async fn identity_changes(
    core: State<'_, Arc<Core>>,
) -> Result<Vec<commands::IdentityChangeView>, CommandError> {
    core.pending_identity_changes().await
}

#[tauri::command]
async fn accept_identity_change(
    core: State<'_, Arc<Core>>,
    user_id: u64,
) -> Result<(), CommandError> {
    core.accept_identity_change(user_id).await
}

#[tauri::command]
fn chat_summary(core: State<'_, Arc<Core>>) -> chat::ChatSummary {
    core.chat_summary()
}

#[tauri::command]
async fn chat_history(
    core: State<'_, Arc<Core>>,
    channel_id: u64,
    before: u64,
) -> Result<chat::HistoryPage, CommandError> {
    core.history(channel_id, before).await
}

#[tauri::command]
async fn channel_members(
    core: State<'_, Arc<Core>>,
    channel_id: u64,
) -> Result<Vec<profiles::ProfileView>, CommandError> {
    core.channel_members(channel_id).await
}

#[tauri::command]
async fn chat_send(
    core: State<'_, Arc<Core>>,
    request: chat::SendRequest,
) -> Result<u64, CommandError> {
    core.send_message(request).await
}

#[tauri::command]
fn chat_cancel_send(core: State<'_, Arc<Core>>, send_id: u64) {
    core.cancel_send(send_id);
}

/// A file to attach: its bytes as the raw request body, its name in the `x-file-name`
/// header (as `encodeURIComponent` writes it).
#[tauri::command]
fn chat_attach(
    core: State<'_, Arc<Core>>,
    request: tauri::ipc::Request<'_>,
) -> Result<u64, CommandError> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::Invalid(
            "expected the file's bytes".to_owned(),
        ));
    };
    let name = request
        .headers()
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(chat::percent_decode)
        .unwrap_or_default();
    core.attach_file(name, bytes.clone())
}

/// Makes a profile picture of a file: its bytes as the raw request body, the square to keep
/// in the `x-crop` header (`x,y,side`, in pixels of the upright picture). Returns its name.
#[tauri::command]
async fn crop_avatar(
    core: State<'_, Arc<Core>>,
    request: tauri::ipc::Request<'_>,
) -> Result<String, CommandError> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::Invalid(
            "expected the picture's bytes".to_owned(),
        ));
    };
    let crop = request
        .headers()
        .get("x-crop")
        .and_then(|v| v.to_str().ok())
        .and_then(profiles::parse_crop)
        .ok_or_else(|| CommandError::Invalid("expected the part to keep".to_owned()))?;
    let bytes = bytes.clone();
    blocking(core.inner(), move |core| core.crop_avatar(&bytes, crop)).await
}

#[tauri::command]
async fn set_profile(
    core: State<'_, Arc<Core>>,
    request: profiles::ProfileRequest,
) -> Result<(), CommandError> {
    core.set_profile(request).await
}

#[tauri::command]
fn chat_discard_attachment(core: State<'_, Arc<Core>>, id: u64) {
    core.discard_attachment(id);
}

#[tauri::command]
async fn chat_edit(
    core: State<'_, Arc<Core>>,
    message_id: u64,
    text: String,
) -> Result<(), CommandError> {
    core.edit_message(message_id, text).await
}

#[tauri::command]
async fn chat_delete(core: State<'_, Arc<Core>>, message_id: u64) -> Result<(), CommandError> {
    core.delete_message(message_id).await
}

#[tauri::command]
async fn chat_mark_read(core: State<'_, Arc<Core>>, channel_id: u64) -> Result<(), CommandError> {
    core.mark_read(channel_id).await
}

#[tauri::command]
async fn chat_typing(core: State<'_, Arc<Core>>, channel_id: u64) -> Result<(), CommandError> {
    core.typing(channel_id).await
}

#[tauri::command]
async fn chat_draft(
    core: State<'_, Arc<Core>>,
    channel_id: u64,
) -> Result<Option<chat::DraftView>, CommandError> {
    core.draft(channel_id).await
}

#[tauri::command]
async fn chat_save_draft(
    core: State<'_, Arc<Core>>,
    channel_id: u64,
    draft: Option<chat::DraftView>,
) -> Result<(), CommandError> {
    core.save_draft(channel_id, draft).await
}

#[tauri::command]
fn chat_open(core: State<'_, Arc<Core>>, channel_id: Option<u64>) {
    core.set_open_chat(channel_id);
}

/// Saves an attachment in the Downloads folder and shows it there.
#[tauri::command]
async fn chat_save_attachment(
    app: AppHandle,
    core: State<'_, Arc<Core>>,
    message_id: u64,
    index: usize,
) -> Result<String, CommandError> {
    use tauri_plugin_opener::OpenerExt as _;
    let dir = app
        .path()
        .download_dir()
        .map_err(|e| CommandError::Failed(format!("no Downloads folder: {e}")))?;
    let path = core.save_attachment(message_id, index, &dir).await?;
    if let Err(error) = app.opener().reveal_item_in_dir(&path) {
        tracing::info!(%error, "cannot show the saved file");
    }
    Ok(path.display().to_string())
}

/// Opens a link of a message in the system browser, after the interface asked the user.
/// Only `http` and `https` links.
#[tauri::command]
fn open_link(app: AppHandle, url: String) -> Result<(), CommandError> {
    use tauri_plugin_opener::OpenerExt as _;
    let parsed =
        url::Url::parse(&url).map_err(|_| CommandError::Invalid("not a link".to_owned()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(CommandError::Invalid(
            "only http and https links open".to_owned(),
        ));
    }
    app.opener()
        .open_url(parsed.as_str(), None::<&str>)
        .map_err(|e| CommandError::Failed(format!("cannot open the link: {e}")))
}

/// Answers a `vocal-media` request: a picture of a message, decrypted in Rust (decision D11),
/// a profile picture or the desktop wallpaper.
fn serve_media(
    app: &AppHandle,
    request: &tauri::http::Request<Vec<u8>>,
    responder: tauri::UriSchemeResponder,
) {
    use tauri::http::{Response, StatusCode, header};
    let refuse = |status: StatusCode| {
        Response::builder()
            .status(status)
            .body(Vec::new())
            .unwrap_or_default()
    };
    let answer = |mime: &str, bytes: Vec<u8>| {
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header("X-Content-Type-Options", "nosniff")
            .header(header::CACHE_CONTROL, "private, max-age=3600")
            .body(bytes)
            .unwrap_or_default()
    };
    // The page's `convertFileSrc` escapes the slash.
    let path = request.uri().path().replace("%2F", "/");
    if path.starts_with(wallpaper::MEDIA_PATH) {
        let dir = app.path().data_dir();
        tauri::async_runtime::spawn_blocking(move || {
            let read = dir
                .map_err(std::io::Error::other)
                .and_then(|d| wallpaper::read(&d));
            responder.respond(match read {
                Ok((bytes, mime)) => answer(mime, bytes),
                Err(error) => {
                    tracing::debug!(%error, "wallpaper not served");
                    refuse(StatusCode::NOT_FOUND)
                }
            });
        });
        return;
    }
    let Some(core) = app.try_state::<Arc<Core>>().map(|c| c.inner().clone()) else {
        responder.respond(refuse(StatusCode::SERVICE_UNAVAILABLE));
        return;
    };
    if let Some(hash) = profiles::parse_avatar_path(&path) {
        tauri::async_runtime::spawn(async move {
            responder.respond(match core.avatar(hash).await {
                Ok(bytes) => answer("image/jpeg", bytes.as_ref().clone()),
                Err(error) => {
                    tracing::debug!(%error, "profile picture not served");
                    refuse(StatusCode::NOT_FOUND)
                }
            });
        });
        return;
    }
    let Some((message_id, index, kind)) = chat::parse_media_path(&path) else {
        responder.respond(refuse(StatusCode::NOT_FOUND));
        return;
    };
    tauri::async_runtime::spawn(async move {
        let response = match core.media(message_id, index, kind).await {
            Ok(media) => answer(media.mime, media.bytes.as_ref().clone()),
            Err(error) => {
                tracing::debug!(%error, "picture not served");
                refuse(StatusCode::NOT_FOUND)
            }
        };
        responder.respond(response);
    });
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
        .register_asynchronous_uri_scheme_protocol("vocal-media", |ctx, request, responder| {
            serve_media(ctx.app_handle(), &request, responder);
        })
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
            let mut core = Core::new(token_store(), Arc::new(DefaultDevices), emit, settings_path);
            if let Ok(dir) = app.path().app_data_dir() {
                core = core.with_chat_dir(dir.join("chat"));
            }
            let handle = app.handle().clone();
            core.set_notifier(Arc::new(move |request| {
                let shown = handle
                    .notification()
                    .builder()
                    .title(request.title)
                    .body(request.body)
                    .show();
                if let Err(error) = shown {
                    tracing::info!(%error, "cannot show the notification");
                }
            }));
            let handle = app.handle().clone();
            core.set_tray_hook(Arc::new(move || tray::refresh(&handle)));
            let core = Arc::new(core);
            let (target, handle) = (core.clone(), app.handle().clone());
            let watcher = shortcuts::Watcher::start(
                ptt::Devices::open,
                core.watched_shortcuts(),
                move |fired| match fired.action {
                    GlobalAction::PushToTalk => target.set_ptt(fired.pressed),
                    GlobalAction::ShowWindow => tray::show_main(&handle),
                    action => {
                        let core = target.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Err(error) = core.shortcut_action(action).await {
                                // Signed out, or not in voice.
                                tracing::debug!(%error, "a shortcut did nothing");
                            }
                        });
                    }
                },
            )?;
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
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => on_close_requested(window, api),
            WindowEvent::Focused(focused) => {
                if let Some(core) = window.app_handle().try_state::<Arc<Core>>() {
                    core.window_focus(*focused);
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            connect,
            disconnect,
            join,
            leave,
            set_voice_state,
            create_invite,
            kick,
            create_channel,
            update_channel,
            delete_channel,
            check_update,
            install_update,
            about,
            take_open_link,
            get_settings,
            update_settings,
            glass,
            wallpaper,
            set_volume,
            list_devices,
            preview_sound,
            capture_shortcut,
            pause_shortcuts,
            current_view,
            mentions_read,
            chat_summary,
            chat_history,
            channel_members,
            chat_send,
            chat_cancel_send,
            chat_attach,
            chat_discard_attachment,
            crop_avatar,
            set_profile,
            chat_edit,
            chat_delete,
            chat_mark_read,
            chat_typing,
            chat_draft,
            chat_save_draft,
            chat_open,
            chat_save_attachment,
            open_link,
            identity_create,
            identity_unlock,
            identity_recover,
            chat_password,
            change_chat_password,
            identity_reset,
            account_devices,
            revoke_device,
            safety_code,
            identity_changes,
            accept_identity_change
        ])
        .run(tauri::generate_context!())
}
