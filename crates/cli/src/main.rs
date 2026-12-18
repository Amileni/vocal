//! `vocal-cli`: command-line client, used for prototyping and tests.
//!
//! `vocal-cli --server HOST:PORT --name NAME --dev-key KEY [--fingerprint HEX]
//! join <channel> [--input in.wav] [--output out.wav]`
//!
//! On Windows, the microphone and speakers replace the files that are not given
//! (`--input-device`, `--output-device`, `--exclusive`, `--backend`; `--list-devices`).

mod known_servers;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};
use tracing::{info, warn};
use vocal_audio::{
    Backend, CaptureBackend, DeviceCapture, DeviceInfo, DeviceKind, DeviceOptions, DevicePlayback,
    FileCapture, FileSink, PlaybackBackend,
};
use vocal_client_core::{
    Client, ClientError, ClientEvent, ConnectOptions, Pipeline, PipelineOptions, ServerTrust,
    fingerprint_hex, parse_fingerprint, server_host,
};
use vocal_protocol::pb;

#[derive(Debug, Parser)]
#[command(version, about = "vocal command-line client")]
struct Args {
    /// Server address, HOST:PORT.
    #[arg(long, required_unless_present = "list_devices")]
    server: Option<String>,
    /// Name shown to the other members.
    #[arg(long, required_unless_present = "list_devices")]
    name: Option<String>,
    /// Development key: `dev_key` in the server configuration.
    #[arg(
        long,
        env = "VOCAL_DEV_KEY",
        hide_env_values = true,
        required_unless_present = "list_devices"
    )]
    dev_key: Option<String>,
    /// SHA-256 fingerprint of the server's self-signed certificate, as the server logs it.
    /// Remembered for the next connections.
    #[arg(long)]
    fingerprint: Option<String>,
    /// Lists the microphones and speakers (Windows), then exits.
    #[arg(long)]
    list_devices: bool,
    /// Windows audio API; `wasapi` falls back to `cpal` if a device cannot be opened.
    #[arg(long, value_enum, default_value_t = BackendArg::Wasapi, global = true)]
    backend: BackendArg,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum BackendArg {
    Wasapi,
    Cpal,
}

impl From<BackendArg> for Backend {
    fn from(arg: BackendArg) -> Self {
        match arg {
            BackendArg::Wasapi => Backend::Wasapi,
            BackendArg::Cpal => Backend::Cpal,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Joins a voice channel. On Windows, the microphone and speakers are used when no file
    /// is given; elsewhere, without files, shows who comes and goes.
    Join {
        /// Channel id or name.
        channel: String,
        /// WAV file to send (48 kHz, mono or stereo), instead of the microphone. Exits once
        /// sent when nothing is played.
        #[arg(long)]
        input: Option<PathBuf>,
        /// WAV file where received voice is written, instead of the speakers. Runs until
        /// Ctrl-C.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Microphone: its name from `--list-devices`, or a unique part of it.
        #[arg(long, conflicts_with = "input")]
        input_device: Option<String>,
        /// Speakers or headset: its name from `--list-devices`, or a unique part of it.
        #[arg(long, conflicts_with = "output")]
        output_device: Option<String>,
        /// WASAPI exclusive mode: lower latency, but other applications lose the devices.
        #[arg(long)]
        exclusive: bool,
    },
}

/// The connection settings, present unless `--list-devices`.
struct Connection<'a> {
    server: &'a str,
    name: &'a str,
    dev_key: &'a str,
    fingerprint: Option<&'a str>,
}

impl Args {
    fn connection(&self) -> anyhow::Result<Connection<'_>> {
        match (&self.server, &self.name, &self.dev_key) {
            (Some(server), Some(name), Some(dev_key)) => Ok(Connection {
                server,
                name,
                dev_key,
                fingerprint: self.fingerprint.as_deref(),
            }),
            _ => bail!("--server, --name and --dev-key are required"),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    let args = Args::parse();
    if args.list_devices {
        let devices = vocal_audio::list_devices(args.backend.into())?;
        print!("{}", format_devices(&devices));
        return Ok(());
    }
    let Some(Command::Join {
        channel,
        input,
        output,
        input_device,
        output_device,
        exclusive,
    }) = &args.command
    else {
        bail!("missing command: join (see --help)");
    };
    let devices = DeviceOptions {
        backend: args.backend.into(),
        exclusive: *exclusive,
        input_device: input_device.clone(),
        output_device: output_device.clone(),
    };
    join(
        &args.connection()?,
        channel,
        input.clone(),
        output.clone(),
        devices,
    )
    .await
}

/// The device list, defaults marked with `*`.
fn format_devices(devices: &[DeviceInfo]) -> String {
    let mut text = String::new();
    for (kind, title) in [
        (DeviceKind::Input, "Microphones"),
        (DeviceKind::Output, "Speakers"),
    ] {
        text.push_str(title);
        text.push_str(" (* default):\n");
        for device in devices.iter().filter(|d| d.kind == kind) {
            let mark = if device.default { '*' } else { ' ' };
            text.push_str(&format!("  {mark} {}\n", device.name));
        }
    }
    text
}

/// Live devices exist only on Windows; elsewhere, device options are an error.
fn live_audio(devices: &DeviceOptions) -> anyhow::Result<bool> {
    if cfg!(windows) {
        return Ok(true);
    }
    if devices.exclusive || devices.input_device.is_some() || devices.output_device.is_some() {
        bail!("live audio devices are only supported on Windows; use --input and --output");
    }
    Ok(false)
}

/// Which certificate to accept, and whether to remember it after connecting.
fn trust(args: &Connection<'_>) -> anyhow::Result<(ServerTrust, bool)> {
    if let Some(text) = args.fingerprint {
        let fingerprint = parse_fingerprint(text)
            .context("--fingerprint: expected 64 hexadecimal digits (SHA-256)")?;
        return Ok((ServerTrust::Fingerprint(fingerprint), true));
    }
    let remembered =
        known_servers::default_path().and_then(|path| known_servers::lookup(&path, args.server));
    if let Some(fingerprint) = remembered {
        return Ok((ServerTrust::Fingerprint(fingerprint), false));
    }
    let host = server_host(args.server)
        .with_context(|| format!("--server {:?}: expected HOST:PORT", args.server))?;
    Ok((
        ServerTrust::WebPki {
            server_name: host.to_owned(),
        },
        false,
    ))
}

/// Adds what the user can do about a refused certificate.
fn explain(error: ClientError) -> anyhow::Error {
    let hint = match &error {
        ClientError::FingerprintMismatch { actual } => format!(
            "if the server log shows this fingerprint (for example after a certificate change), \
             run again with --fingerprint {}",
            fingerprint_hex(actual)
        ),
        ClientError::Certificate(_) => "for a self-signed certificate, pass --fingerprint with \
             the value from the server log"
            .to_owned(),
        _ => return error.into(),
    };
    anyhow::Error::new(error).context(hint)
}

/// A channel given by id or by name (case ignored).
fn find_channel<'a>(state: &'a pb::ServerState, wanted: &str) -> Option<&'a pb::Channel> {
    let id: Option<u64> = wanted.parse().ok();
    state
        .channels
        .iter()
        .find(|c| Some(c.id) == id || c.name.eq_ignore_ascii_case(wanted))
}

async fn wait_flag(flag: &AtomicBool) {
    while !flag.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn join(
    args: &Connection<'_>,
    channel: &str,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    devices: DeviceOptions,
) -> anyhow::Result<()> {
    let live = live_audio(&devices)?;
    let (trust, remember) = trust(args)?;
    let pinned = match trust {
        ServerTrust::Fingerprint(fp) => Some(fp),
        ServerTrust::WebPki { .. } => None,
    };
    let (client, mut events) = Client::connect(ConnectOptions {
        server: args.server.to_owned(),
        trust,
        dev_key: args.dev_key.to_owned(),
        display_name: args.name.to_owned(),
    })
    .await
    .map_err(explain)?;
    if let (true, Some(fp), Some(path)) = (remember, pinned, known_servers::default_path()) {
        match known_servers::remember(&path, args.server, &fp) {
            Ok(()) => info!(path = %path.display(), "fingerprint remembered"),
            Err(error) => warn!(%error, path = %path.display(), "cannot remember the fingerprint"),
        }
    }

    let Some(ClientEvent::State(state)) = events.recv().await else {
        bail!("the server did not send its state");
    };
    let Some(target) = find_channel(&state, channel) else {
        let names: Vec<String> = state
            .channels
            .iter()
            .map(|c| format!("{} ({})", c.id, c.name))
            .collect();
        bail!("no channel {channel:?}; channels: {}", names.join(", "));
    };
    let profile = target.profile();
    client.join(target.id).await?;
    info!(channel = %target.name, id = target.id, ?profile, "joined");

    let (capture, finished): (Option<Box<dyn CaptureBackend>>, Option<Arc<AtomicBool>>) =
        match &input {
            Some(path) => {
                let capture = FileCapture::open(path)
                    .with_context(|| format!("cannot read {}", path.display()))?;
                let finished = capture.finished();
                (Some(Box::new(capture)), Some(finished))
            }
            None if live => (Some(Box::new(DeviceCapture::new(devices.clone()))), None),
            None => (None, None),
        };
    let (playback, sink_error): (Option<Box<dyn PlaybackBackend>>, _) = match &output {
        Some(path) => {
            let sink = FileSink::new(path);
            let error = sink.error_slot();
            (Some(Box::new(sink)), Some(error))
        }
        None if live => (Some(Box::new(DevicePlayback::new(devices))), None),
        None => (None, None),
    };
    let plays = playback.is_some();
    let pipeline = Pipeline::start(
        &client,
        PipelineOptions {
            profile,
            capture,
            playback,
            loss: None,
        },
    )
    .context("cannot start the audio")?;
    let voice = pipeline.input();
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    let input_sent = async {
        match &finished {
            Some(flag) => wait_flag(flag).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(input_sent);
    let mut sent = false;
    let result = loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(ClientEvent::Voice { speaker, header, payload }) => {
                    voice.push(speaker, header, &payload);
                }
                Some(ClientEvent::Member(m)) => {
                    if !m.connected {
                        voice.forget(m.session_id);
                    }
                    info!(
                        session = m.session_id, name = %m.display_name, channel = m.channel_id,
                        muted = m.muted, deafened = m.deafened, connected = m.connected, "member"
                    );
                }
                Some(ClientEvent::State(state)) => {
                    info!(members = state.members.len(), "server state");
                }
                Some(ClientEvent::Reconnecting) => warn!("connection lost, reconnecting"),
                Some(ClientEvent::Reconnected) => info!("reconnected"),
                Some(ClientEvent::Disconnected(error)) => break Err(explain(error)),
                None => break Ok(()),
            },
            () = &mut input_sent, if !sent => {
                sent = true;
                pipeline.end_talk();
                info!("input sent");
                if !plays {
                    // Let the last packets leave before closing.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    break Ok(());
                }
            }
            _ = &mut ctrl_c => {
                info!("stopping");
                break Ok(());
            }
        }
    };
    pipeline.stop();
    client.close().await;
    if let Some(error) = sink_error.and_then(|slot| slot.lock().ok().and_then(|mut e| e.take())) {
        bail!(
            "cannot write {}: {error}",
            output.unwrap_or_default().display()
        );
    }
    if let Some(path) = &output {
        info!(path = %path.display(), "output written");
    }
    result
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn command_line_is_consistent() {
        Args::command().debug_assert();
    }

    #[test]
    fn join_command_parses() {
        let args = Args::try_parse_from([
            "vocal-cli",
            "--server",
            "vocal.example.org:4433",
            "--name",
            "alice",
            "--dev-key",
            "k",
            "--fingerprint",
            &"ab".repeat(32),
            "join",
            "Music",
            "--input",
            "in.wav",
        ])
        .unwrap();
        let (trust, remember) = trust(&args.connection().unwrap()).unwrap();
        assert_eq!(trust, ServerTrust::Fingerprint([0xAB; 32]));
        assert!(remember);
        let Some(Command::Join {
            channel,
            input,
            output,
            input_device,
            exclusive,
            ..
        }) = args.command
        else {
            panic!("join expected");
        };
        assert_eq!(channel, "Music");
        assert_eq!(input, Some(PathBuf::from("in.wav")));
        assert_eq!(output, None);
        assert_eq!(input_device, None);
        assert!(!exclusive);
        assert_eq!(args.backend, BackendArg::Wasapi);
    }

    #[test]
    fn device_options_parse() {
        let args = Args::try_parse_from([
            "vocal-cli",
            "--server",
            "vocal.example.org:4433",
            "--name",
            "a",
            "--dev-key",
            "k",
            "join",
            "Voice",
            "--input-device",
            "Headset",
            "--output-device",
            "Speakers",
            "--exclusive",
            "--backend",
            "cpal",
        ])
        .unwrap();
        assert_eq!(args.backend, BackendArg::Cpal);
        let Some(Command::Join {
            input_device,
            output_device,
            exclusive,
            ..
        }) = args.command
        else {
            panic!("join expected");
        };
        assert_eq!(input_device.as_deref(), Some("Headset"));
        assert_eq!(output_device.as_deref(), Some("Speakers"));
        assert!(exclusive);
    }

    #[test]
    fn a_file_and_a_device_conflict() {
        let result = Args::try_parse_from([
            "vocal-cli",
            "--server",
            "s:1",
            "--name",
            "a",
            "--dev-key",
            "k",
            "join",
            "1",
            "--input",
            "in.wav",
            "--input-device",
            "Mic",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn listing_devices_needs_no_server() {
        let args = Args::try_parse_from(["vocal-cli", "--list-devices"]).unwrap();
        assert!(args.list_devices);
        assert!(args.connection().is_err());
        // Without it, the connection settings stay required.
        assert!(Args::try_parse_from(["vocal-cli", "join", "1"]).is_err());
    }

    #[test]
    fn devices_are_listed_by_kind() {
        let device = |kind, name: &str, default| DeviceInfo {
            kind,
            name: name.to_owned(),
            default,
        };
        let text = format_devices(&[
            device(DeviceKind::Output, "Speakers (Realtek)", true),
            device(DeviceKind::Input, "Headset (USB)", false),
            device(DeviceKind::Input, "Microphone (Realtek)", true),
        ]);
        assert_eq!(
            text,
            "Microphones (* default):\n    Headset (USB)\n  * Microphone (Realtek)\n\
             Speakers (* default):\n  * Speakers (Realtek)\n"
        );
    }

    #[test]
    fn device_options_need_windows() {
        let options = DeviceOptions {
            input_device: Some("Mic".to_owned()),
            ..DeviceOptions::default()
        };
        assert_eq!(live_audio(&options).is_ok(), cfg!(windows));
        assert_eq!(
            live_audio(&DeviceOptions::default()).unwrap(),
            cfg!(windows)
        );
    }

    #[test]
    fn bad_fingerprint_is_refused() {
        let args = Args::try_parse_from([
            "vocal-cli",
            "--server",
            "vocal.example.org:4433",
            "--name",
            "a",
            "--dev-key",
            "k",
            "--fingerprint",
            "1234",
            "join",
            "1",
        ])
        .unwrap();
        assert!(trust(&args.connection().unwrap()).is_err());
    }

    #[test]
    fn channel_by_id_or_name() {
        let state = pb::ServerState {
            channels: vec![
                pb::Channel {
                    id: 1,
                    name: "Voice".to_owned(),
                    ..Default::default()
                },
                pb::Channel {
                    id: 4,
                    name: "Music".to_owned(),
                    ..Default::default()
                },
            ],
            members: vec![],
        };
        assert_eq!(find_channel(&state, "4").map(|c| c.id), Some(4));
        assert_eq!(find_channel(&state, "music").map(|c| c.id), Some(4));
        assert_eq!(find_channel(&state, "7").map(|c| c.id), None);
    }
}
