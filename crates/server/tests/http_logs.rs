//! No invitation token or password reaches the logs (`docs/spec/06-security.md`). Alone in its
//! file: it installs the global log subscriber.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::Write;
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

async fn post_json(addr: std::net::SocketAddr, body: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "POST /api/v1/invites/redeem HTTP/1.1\r\nHost: vocal.example.org\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    raw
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
    let text =
        std::fs::read_to_string(invites::first_admin_path(&dir.path().join("data"))).unwrap();
    let (_, first_admin) = text.trim().rsplit_once("/invite/").unwrap();
    let first_admin = first_admin.to_owned();
    let password = "a secret that must stay secret";
    let body = format!(r#"{{"token":"{first_admin}","username":"admin","password":"{password}"}}"#);
    assert!(
        post_json(server.http_addr(), &body)
            .await
            .starts_with("HTTP/1.1 201")
    );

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
    server.shutdown().await;

    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains("first-admin.url"),
        "the file path is logged:\n{logs}"
    );
    assert!(logs.contains("invitation created"), "{logs}");
    for secret in [first_admin.as_str(), invite, password, PASSWORD] {
        assert!(
            !logs.contains(secret),
            "{secret} found in the logs:\n{logs}"
        );
    }
}
