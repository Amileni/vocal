//! `vocal-cli`: command-line client, used for prototyping and tests.
//!
//! `vocal-cli --server HOST:PORT --name NAME --dev-key KEY [--fingerprint HEX]
//! join <channel> [--input in.wav] [--output out.wav]`

mod known_servers;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use tracing::{info, warn};
use vocal_audio::{CaptureBackend, FileCapture, FileSink, PlaybackBackend};
use vocal_client_core::{
    Client, ClientError, ClientEvent, ConnectOptions, Pipeline, PipelineOptions, ServerTrust,
    fingerprint_hex, parse_fingerprint, server_host,
};
use vocal_protocol::pb;

#[derive(Debug, Parser)]
#[command(version, about = "vocal command-line client")]
struct Args {
    /// Server address, HOST:PORT.
    #[arg(long)]
    server: String,
    /// Name shown to the other members.
    #[arg(long)]
    name: String,
    /// Development key: `dev_key` in the server configuration.
    #[arg(long, env = "VOCAL_DEV_KEY", hide_env_values = true)]
    dev_key: String,
    /// SHA-256 fingerprint of the server's self-signed certificate, as the server logs it.
    /// Remembered for the next connections.
    #[arg(long)]
    fingerprint: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Joins a voice channel. Without files, shows who comes and goes.
    Join {
        /// Channel id or name.
        channel: String,
        /// WAV file to send (48 kHz, mono or stereo). Without `--output`, exits once sent.
        #[arg(long)]
        input: Option<PathBuf>,
        /// WAV file where received voice is written. Runs until Ctrl-C.
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    let args = Args::parse();
    let Command::Join {
        ref channel,
        ref input,
        ref output,
    } = args.command;
    join(&args, channel, input.clone(), output.clone()).await
}

/// Which certificate to accept, and whether to remember it after connecting.
fn trust(args: &Args) -> anyhow::Result<(ServerTrust, bool)> {
    if let Some(text) = &args.fingerprint {
        let fingerprint = parse_fingerprint(text)
            .context("--fingerprint: expected 64 hexadecimal digits (SHA-256)")?;
        return Ok((ServerTrust::Fingerprint(fingerprint), true));
    }
    let remembered =
        known_servers::default_path().and_then(|path| known_servers::lookup(&path, &args.server));
    if let Some(fingerprint) = remembered {
        return Ok((ServerTrust::Fingerprint(fingerprint), false));
    }
    let host = server_host(&args.server)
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
    args: &Args,
    channel: &str,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
) -> anyhow::Result<()> {
    let (trust, remember) = trust(args)?;
    let pinned = match trust {
        ServerTrust::Fingerprint(fp) => Some(fp),
        ServerTrust::WebPki { .. } => None,
    };
    let (client, mut events) = Client::connect(ConnectOptions {
        server: args.server.clone(),
        trust,
        dev_key: args.dev_key.clone(),
        display_name: args.name.clone(),
    })
    .await
    .map_err(explain)?;
    if let (true, Some(fp), Some(path)) = (remember, pinned, known_servers::default_path()) {
        match known_servers::remember(&path, &args.server, &fp) {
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
            None => (None, None),
        };
    let (playback, sink_error): (Option<Box<dyn PlaybackBackend>>, _) = match &output {
        Some(path) => {
            let sink = FileSink::new(path);
            let error = sink.error_slot();
            (Some(Box::new(sink)), Some(error))
        }
        None => (None, None),
    };
    let pipeline = Pipeline::start(
        &client,
        PipelineOptions {
            profile,
            capture,
            playback,
            loss: None,
        },
    )?;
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
                if output.is_none() {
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
        let (trust, remember) = trust(&args).unwrap();
        assert_eq!(trust, ServerTrust::Fingerprint([0xAB; 32]));
        assert!(remember);
        let Command::Join {
            channel,
            input,
            output,
        } = args.command;
        assert_eq!(channel, "Music");
        assert_eq!(input, Some(PathBuf::from("in.wav")));
        assert_eq!(output, None);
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
        assert!(trust(&args).is_err());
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
