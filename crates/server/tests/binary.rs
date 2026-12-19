//! The real binary, started outside any container from `config.example.toml`.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const STEP: Duration = Duration::from_secs(10);

/// Copies the example configuration next to a fresh data directory, on a free local port.
fn example_config(dir: &std::path::Path) -> std::path::PathBuf {
    let example = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config.example.toml"
    ))
    .unwrap();
    let listen = "quic_listen = \"0.0.0.0:4433\"";
    assert_eq!(example.matches(listen).count(), 1, "example changed");
    let http = "http_listen = \"127.0.0.1:8080\"";
    assert_eq!(example.matches(http).count(), 1, "example changed");
    let path = dir.join("config.toml");
    std::fs::write(
        &path,
        example
            .replace(listen, "quic_listen = \"127.0.0.1:0\"")
            .replace(http, "http_listen = \"127.0.0.1:0\""),
    )
    .unwrap();
    path
}

/// Forwards the child's output lines to a channel.
fn lines(child: &mut Child) -> mpsc::Receiver<String> {
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn wait_exit(mut child: Child) -> ExitStatus {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    rx.recv_timeout(STEP)
        .expect("the server did not stop in time")
        .unwrap()
}

#[test]
fn binary_starts_from_example_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = example_config(dir.path());

    let mut child = Command::new(env!("CARGO_BIN_EXE_vocal-server"))
        .arg("--config")
        .arg(&config)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = lines(&mut child);
    loop {
        let line = output
            .recv_timeout(STEP)
            .expect("the server did not report that it is listening");
        if line.contains("vocal-server listening") {
            assert!(line.contains("fingerprint="), "{line}");
            break;
        }
    }
    assert!(dir.path().join("data/tls/self-signed.crt").is_file());

    stop(child);
}

/// SIGTERM, then a clean exit (Unix). Elsewhere the process is only killed.
#[cfg(unix)]
fn stop(child: Child) {
    let status = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let status = wait_exit(child);
    assert!(status.success(), "exit status after SIGTERM: {status}");
}

#[cfg(not(unix))]
fn stop(mut child: Child) {
    child.kill().unwrap();
    wait_exit(child);
}
