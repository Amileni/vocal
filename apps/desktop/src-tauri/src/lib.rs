//! vocal desktop application: a thin Tauri interface over `vocal-client-core`.
//!
//! The webview never opens network connections; it calls the commands below and listens to
//! one event stream, [`EVENT`].

mod about;
mod commands;
mod tokens;

use std::sync::Arc;

use tauri::{Emitter, Manager, State};

pub use about::{About, about_info};
pub use commands::{
    AudioDevices, AudioPair, ChannelView, CommandError, ConnectRequest, Core, Emit, MemberView,
    UiEvent,
};
pub use tokens::{MemoryStore, TokenStore};

/// Name of the event that carries every [`UiEvent`].
pub const EVENT: &str = "vocal:event";

/// The system's default devices (Windows only; elsewhere the call has no sound).
struct DefaultDevices;

impl AudioDevices for DefaultDevices {
    #[cfg(windows)]
    fn open(&self) -> AudioPair {
        use vocal_audio::{DeviceCapture, DeviceOptions, DevicePlayback};
        AudioPair {
            capture: Some(Box::new(DeviceCapture::new(DeviceOptions::default()))),
            playback: Some(Box::new(DevicePlayback::new(DeviceOptions::default()))),
        }
    }

    #[cfg(not(windows))]
    fn open(&self) -> AudioPair {
        AudioPair::default()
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
async fn connect(core: State<'_, Core>, request: ConnectRequest) -> Result<u32, CommandError> {
    core.connect(request).await
}

#[tauri::command]
async fn disconnect(core: State<'_, Core>) -> Result<(), CommandError> {
    core.disconnect().await;
    Ok(())
}

#[tauri::command]
async fn join(core: State<'_, Core>, channel_id: u64) -> Result<(), CommandError> {
    core.join(channel_id).await
}

#[tauri::command]
async fn leave(core: State<'_, Core>) -> Result<(), CommandError> {
    core.leave().await
}

#[tauri::command]
async fn set_voice_state(
    core: State<'_, Core>,
    muted: bool,
    deafened: bool,
) -> Result<(), CommandError> {
    core.set_voice_state(muted, deafened).await
}

#[tauri::command]
fn about() -> About {
    about_info()
}

/// Starts the application; returns when its window is closed.
pub fn run() -> tauri::Result<()> {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let emit: Emit = Arc::new(move |event| {
                let _ = handle.emit(EVENT, event);
            });
            app.manage(Core::new(token_store(), Arc::new(DefaultDevices), emit));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            connect,
            disconnect,
            join,
            leave,
            set_voice_state,
            about
        ])
        .run(tauri::generate_context!())
}
