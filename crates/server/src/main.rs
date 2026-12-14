//! `vocal-server --config <path>`.

use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Context, bail};
use tracing::info;
use vocal_server::{Config, ServerOptions};

const USAGE: &str = "usage: vocal-server [--config <path>]   (default: config.toml)";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(std::io::stdout().is_terminal())
        .init();

    let Some(config_path) = parse_args(std::env::args_os().skip(1).collect())? else {
        return Ok(());
    };
    let config = Config::load(&config_path)?;
    let server = vocal_server::start(config, ServerOptions::default()).await?;

    shutdown_signal().await?;
    info!("shutting down");
    server.shutdown().await;
    Ok(())
}

/// Returns the configuration path, or `None` when only help or the version was asked for.
fn parse_args(args: Vec<OsString>) -> anyhow::Result<Option<PathBuf>> {
    let mut args = args.into_iter();
    let mut config = PathBuf::from("config.toml");
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--config") => {
                config = args.next().map(PathBuf::from).context(USAGE)?;
            }
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(None);
            }
            Some("--version" | "-V") => {
                println!("vocal-server {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            _ => bail!("unexpected argument {arg:?}\n{USAGE}"),
        }
    }
    Ok(Some(config))
}

/// SIGTERM (Unix) or Ctrl-C.
async fn shutdown_signal() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}
