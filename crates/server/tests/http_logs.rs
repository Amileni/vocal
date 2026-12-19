//! No invitation token or password reaches the logs (`docs/spec/06-security.md`). Alone in its
//! file: it installs the global log subscriber.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use common::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use vocal_protocol::pb::{self, client_message, server_message};
use vocal_server::perm::ADMINISTRATOR;
use vocal_server::{accounts, invites};

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One request on a fresh connection; returns the raw response.
async fn send(
    addr: SocketAddr,
    method: &str,
    path: &str,
    content_type: &str,
    body: &str,
) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: vocal.example.org\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    raw
}

async fn get(addr: SocketAddr, path: &str) -> String {
    send(addr, "GET", path, "text/plain", "").await
}

#[tokio::test]
async fn tokens_and_passwords_are_never_logged() {
    let logs = Captured::default();
    let writer = logs.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .init();

    let (dir, server) = start_server().await;
    let addr = server.http_addr();
    let text =
        std::fs::read_to_string(invites::first_admin_path(&dir.path().join("data"))).unwrap();
    let (_, first_admin) = text.trim().rsplit_once("/invite/").unwrap();
    let first_admin = first_admin.to_owned();

    // The page whose URL holds the token, valid then used; then both redemption formats.
    let page = format!("/invite/{first_admin}");
    assert!(get(addr, &page).await.starts_with("HTTP/1.1 200"));
    let password = "a secret that must stay secret";
    let body = format!(r#"{{"token":"{first_admin}","username":"admin","password":"{password}"}}"#);
    let response = send(
        addr,
        "POST",
        "/api/v1/invites/redeem",
        "application/json",
        &body,
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 201"), "{response}");
    assert!(get(addr, &page).await.starts_with("HTTP/1.1 404"));

    accounts::create_user(server.db(), "boss", PASSWORD, &[ADMINISTRATOR])
        .await
        .unwrap();
    let endpoint = client_endpoint(&server);
    let mut admin = Client::login_existing(&endpoint, &server, "boss").await;
    let reply = admin
        .request(client_message::Body::CreateInvite(pb::CreateInvite {}))
        .await;
    let server_message::Body::InviteCreated(created) = reply else {
        panic!("expected InviteCreated, got {reply:?}");
    };
    let (_, invite) = created.url.rsplit_once("/invite/").unwrap();
    let invite = invite.to_owned();
    assert!(
        get(addr, &format!("/invite/{invite}"))
            .await
            .starts_with("HTTP/1.1 200")
    );
    let form = format!("token={invite}&username=friend&password=another+secret+password");
    let content_type = "application/x-www-form-urlencoded";
    let response = send(addr, "POST", "/api/v1/invites/redeem", content_type, &form).await;
    assert!(response.starts_with("HTTP/1.1 201"), "{response}");
    server.shutdown().await;

    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains("first-admin.url"),
        "the file path is logged:\n{logs}"
    );
    assert!(logs.contains("invitation created"), "{logs}");
    let secrets = [
        first_admin.as_str(),
        invite.as_str(),
        password,
        "another secret password",
        "another+secret+password",
        PASSWORD,
    ];
    for secret in secrets {
        assert!(
            !logs.contains(secret),
            "{secret} found in the logs:\n{logs}"
        );
    }
}
