//! `vocal-server [--config <path>] [channel ...]`.

use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Context, bail};
use tracing::info;
use vocal_protocol::pb;
use vocal_server::channels::{self, ChannelCommand};
use vocal_server::{Config, ServerOptions};

const USAGE: &str = "\
usage: vocal-server [--config <path>]                 run the server (default: config.toml)
       vocal-server [--config <path>] channel list
       vocal-server [--config <path>] channel add <name> [--parent <id>] [--profile <profile>] [--bitrate <kb/s>]
       vocal-server [--config <path>] channel bitrate <id> <kb/s | default>
       vocal-server [--config <path>] channel rename <id> <name>
       vocal-server [--config <path>] channel remove <id>
       vocal-server [--config <path>] backup <dir>      while the server runs or not
       vocal-server [--config <path>] restore <dir>     with the server stopped
profiles: voice (default), low-latency, eco, music, lossy
bitrates: 16 to 384 kb/s; without one, the profile's own
channel commands need the server stopped";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Help or version printed: nothing else to do.
    Done,
    Serve(PathBuf),
    Channel(PathBuf, ChannelCommand),
    Backup(PathBuf, PathBuf),
    Restore(PathBuf, PathBuf),
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(std::io::stdout().is_terminal())
        .init();

    match parse_args(std::env::args_os().skip(1).collect())? {
        Action::Done => Ok(()),
        Action::Channel(config_path, command) => {
            let config = Config::load(&config_path)?;
            let text = channels::run_command(&config.data_dir, command).await?;
            print!("{text}");
            if !text.ends_with('\n') {
                println!();
            }
            Ok(())
        }
        Action::Backup(config_path, dir) => {
            let config = Config::load(&config_path)?;
            let manifest = vocal_server::backup::backup(&config.data_dir, &dir)?;
            println!(
                "backed up into {}: schema {}, {} file(s)",
                dir.display(),
                manifest.schema_version,
                manifest.files
            );
            Ok(())
        }
        Action::Restore(config_path, dir) => {
            let config = Config::load(&config_path)?;
            let manifest = vocal_server::backup::restore(&config.data_dir, &dir)?;
            println!(
                "restored (schema {}, {} file(s)); clients start new encryption groups and \
                 read older messages through their key backups",
                manifest.schema_version, manifest.files
            );
            Ok(())
        }
        Action::Serve(config_path) => {
            let config = Config::load(&config_path)?;
            // Listening before the start: a SIGTERM sent once the server says it listens
            // must stop it cleanly, not kill it.
            let stop = shutdown_signal()?;
            let server = vocal_server::start(config, ServerOptions::default()).await?;
            stop.await?;
            info!("shutting down");
            server.shutdown().await;
            Ok(())
        }
    }
}

fn parse_args(args: Vec<OsString>) -> anyhow::Result<Action> {
    let mut words = Vec::new();
    for arg in args {
        match arg.into_string() {
            Ok(word) => words.push(word),
            Err(arg) => bail!("unexpected argument {arg:?}\n{USAGE}"),
        }
    }
    let mut words = words.into_iter();
    let mut config = PathBuf::from("config.toml");
    while let Some(word) = words.next() {
        match word.as_str() {
            "--config" => config = words.next().map(PathBuf::from).context(USAGE)?,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(Action::Done);
            }
            "--version" | "-V" => {
                println!("vocal-server {}", env!("CARGO_PKG_VERSION"));
                return Ok(Action::Done);
            }
            "channel" => {
                let command = parse_channel(words.collect())?;
                return Ok(Action::Channel(config, command));
            }
            "backup" | "restore" => {
                let (Some(dir), None) = (words.next(), words.next()) else {
                    bail!("{word} takes one directory\n{USAGE}");
                };
                let dir = PathBuf::from(dir);
                return Ok(if word == "backup" {
                    Action::Backup(config, dir)
                } else {
                    Action::Restore(config, dir)
                });
            }
            _ => bail!("unexpected argument {word:?}\n{USAGE}"),
        }
    }
    Ok(Action::Serve(config))
}

fn parse_channel(words: Vec<String>) -> anyhow::Result<ChannelCommand> {
    let id = |text: &str| -> anyhow::Result<u64> {
        text.parse()
            .with_context(|| format!("not a channel id: {text:?}\n{USAGE}"))
    };
    let bitrate = |text: &str| -> anyhow::Result<u32> {
        if text == "default" {
            return Ok(0);
        }
        let kbps = text
            .parse()
            .with_context(|| format!("not a bitrate: {text:?}\n{USAGE}"))?;
        channels::check_bitrate(kbps)?;
        Ok(kbps)
    };
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["list"] => Ok(ChannelCommand::List),
        ["rename", channel, name] => Ok(ChannelCommand::Rename {
            id: id(channel)?,
            name: (*name).to_owned(),
        }),
        ["bitrate", channel, kbps] => Ok(ChannelCommand::Bitrate {
            id: id(channel)?,
            kbps: bitrate(kbps)?,
        }),
        ["remove", channel] => Ok(ChannelCommand::Remove { id: id(channel)? }),
        ["add", name, options @ ..] => {
            let mut parent_id = 0;
            let mut profile = pb::AudioProfile::Voice;
            let mut bitrate_kbps = 0;
            let mut options = options.iter();
            while let Some(&option) = options.next() {
                let value = options
                    .next()
                    .with_context(|| format!("{option} needs a value"))?;
                match option {
                    "--parent" => parent_id = id(value)?,
                    "--bitrate" => bitrate_kbps = bitrate(value)?,
                    "--profile" => {
                        profile = channels::parse_profile(value)
                            .with_context(|| format!("unknown profile {value:?}\n{USAGE}"))?;
                    }
                    _ => bail!("unexpected argument {option:?}\n{USAGE}"),
                }
            }
            Ok(ChannelCommand::Add {
                name: (*name).to_owned(),
                parent_id,
                profile,
                bitrate_kbps,
            })
        }
        _ => bail!("{USAGE}"),
    }
}

/// Resolves on SIGTERM or SIGINT (Unix), or Ctrl-C elsewhere. Unix signals are caught from
/// the call on.
fn shutdown_signal() -> anyhow::Result<impl Future<Output = anyhow::Result<()>>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        Ok(async move {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
            Ok(())
        })
    }
    #[cfg(not(unix))]
    {
        Ok(async {
            tokio::signal::ctrl_c().await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn parse(words: &[&str]) -> anyhow::Result<Action> {
        parse_args(words.iter().map(OsString::from).collect())
    }

    #[test]
    fn serve_is_the_default() {
        assert_eq!(parse(&[]).unwrap(), Action::Serve("config.toml".into()));
        assert_eq!(
            parse(&["--config", "a.toml"]).unwrap(),
            Action::Serve("a.toml".into())
        );
    }

    #[test]
    fn backup_commands_parse() {
        assert_eq!(
            parse(&["--config", "a.toml", "backup", "/srv/b"]).unwrap(),
            Action::Backup("a.toml".into(), "/srv/b".into())
        );
        assert_eq!(
            parse(&["restore", "b"]).unwrap(),
            Action::Restore("config.toml".into(), "b".into())
        );
        assert!(parse(&["backup"]).is_err());
        assert!(parse(&["restore", "a", "b"]).is_err());
    }

    #[test]
    fn channel_commands_parse() {
        assert_eq!(
            parse(&["--config", "a.toml", "channel", "list"]).unwrap(),
            Action::Channel("a.toml".into(), ChannelCommand::List)
        );
        assert_eq!(
            parse(&[
                "channel",
                "add",
                "Games",
                "--parent",
                "1",
                "--profile",
                "music",
                "--bitrate",
                "256"
            ])
            .unwrap(),
            Action::Channel(
                "config.toml".into(),
                ChannelCommand::Add {
                    name: "Games".into(),
                    parent_id: 1,
                    profile: pb::AudioProfile::Music,
                    bitrate_kbps: 256
                }
            )
        );
        assert_eq!(
            parse(&["channel", "rename", "2", "Quiet room"]).unwrap(),
            Action::Channel(
                "config.toml".into(),
                ChannelCommand::Rename {
                    id: 2,
                    name: "Quiet room".into()
                }
            )
        );
        for (text, kbps) in [("128", 128), ("default", 0)] {
            assert_eq!(
                parse(&["channel", "bitrate", "2", text]).unwrap(),
                Action::Channel(
                    "config.toml".into(),
                    ChannelCommand::Bitrate { id: 2, kbps }
                )
            );
        }
        assert!(parse(&["channel", "bitrate", "2", "8"]).is_err());
        assert!(parse(&["channel", "bitrate", "2", "500"]).is_err());
        assert!(parse(&["channel", "remove", "x"]).is_err());
        assert!(parse(&["channel", "add", "A", "--profile", "loud"]).is_err());
        assert!(parse(&["channel"]).is_err());
    }
}
