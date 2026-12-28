//! HTTP listener: health check, invitations, first administrator, security headers (T2.4).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use vocal_protocol::pb::{self, client_message, server_message};
use vocal_server::perm::{ADMINISTRATOR, MEMBER};
use vocal_server::{ServerHandle, accounts, auth, invites};

/// A parsed HTTP/1.1 response.
#[derive(Debug)]
struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Sends one request on a fresh connection and reads the whole response.
async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    body: &str,
) -> Response {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: vocal.example.org\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in extra {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(STEP, stream.read_to_end(&mut raw))
        .await
        .expect("HTTP response timed out")
        .unwrap();
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
        .collect();
    Response {
        status,
        headers,
        body: body.to_owned(),
    }
}

async fn get(server: &ServerHandle, path: &str) -> Response {
    http(server.http_addr(), "GET", path, &[], "").await
}

fn redeem_json(token: &str, username: &str, password: &str) -> String {
    format!(r#"{{"token":"{token}","username":"{username}","password":"{password}"}}"#)
}

async fn redeem(server: &ServerHandle, token: &str, username: &str, password: &str) -> Response {
    http(
        server.http_addr(),
        "POST",
        "/api/v1/invites/redeem",
        &[("Content-Type", "application/json")],
        &redeem_json(token, username, password),
    )
    .await
}

/// A new Member invitation; returns the token as it appears in links.
async fn member_invite(server: &ServerHandle) -> String {
    let invite = invites::create(server.db(), "https://vocal.example.org", None, MEMBER)
        .await
        .unwrap();
    invites::token_hex(&invite.token)
}

/// The token in the first-administrator file.
fn first_admin_token(dir: &std::path::Path) -> String {
    let text = std::fs::read_to_string(invites::first_admin_path(&dir.join("data"))).unwrap();
    let (_, token) = text.trim().rsplit_once("/invite/").unwrap();
    token.to_owned()
}

async fn groups_of(server: &ServerHandle, user_id: u64) -> Vec<u64> {
    server
        .db()
        .call(move |conn| {
            let mut stmt =
                conn.prepare("SELECT group_id FROM user_groups WHERE user_id = ?1 ORDER BY 1")?;
            let rows = stmt.query_map([i64::try_from(user_id).unwrap()], |row| {
                row.get::<_, i64>(0)
            })?;
            Ok(rows.map(|id| u64::try_from(id.unwrap()).unwrap()).collect())
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn healthz_checks_database() {
    let (_dir, server) = start_server().await;
    assert_eq!(get(&server, "/healthz").await.status, 200);
    server.db().stop();
    assert_eq!(get(&server, "/healthz").await.status, 503);
    server.shutdown().await;
}

#[tokio::test]
async fn redeem_creates_member() {
    let (_dir, server) = start_server().await;
    let token = member_invite(&server).await;
    let response = redeem(&server, &token, "Alice", PASSWORD).await;
    assert_eq!(response.status, 201, "{response:?}");
    assert!(response.body.contains("user_id"));

    let account = server
        .db()
        .call(|conn| accounts::find_by_username(conn, "alice"))
        .await
        .unwrap()
        .expect("account created in lowercase");
    assert_eq!(groups_of(&server, account.id).await, vec![MEMBER]);

    let endpoint = client_endpoint(&server);
    let client = Client::login_existing(&endpoint, &server, "alice").await;
    assert_eq!(client.user_id, account.id);
    server.shutdown().await;
}

#[tokio::test]
async fn redeem_twice_fails() {
    let (_dir, server) = start_server().await;
    let token = member_invite(&server).await;
    assert_eq!(redeem(&server, &token, "alice", PASSWORD).await.status, 201);
    assert_eq!(redeem(&server, &token, "bob", PASSWORD).await.status, 404);
    assert_eq!(get(&server, &format!("/invite/{token}")).await.status, 404);
    server.shutdown().await;
}

#[tokio::test]
async fn expired_invite_fails() {
    let (_dir, server) = start_server().await;
    let token = auth::new_token().unwrap();
    let hash = auth::token_hash(&token);
    let long_ago = accounts::now_ms() - invites::INVITE_LIFETIME_MS - 1;
    server
        .db()
        .call(move |conn| invites::insert(conn, None, MEMBER, &hash, long_ago))
        .await
        .unwrap();
    let expired = invites::token_hex(&token);
    assert_eq!(
        redeem(&server, &expired, "alice", PASSWORD).await.status,
        404
    );
    assert_eq!(
        get(&server, &format!("/invite/{expired}")).await.status,
        404
    );
    let unknown = "ab".repeat(32);
    assert_eq!(
        redeem(&server, &unknown, "alice", PASSWORD).await.status,
        404
    );
    assert_eq!(
        redeem(&server, "not-hex", "alice", PASSWORD).await.status,
        404
    );
    server.shutdown().await;
}

#[tokio::test]
async fn redeem_validates_username_and_password() {
    let (_dir, server) = start_server().await;
    let token = member_invite(&server).await;
    assert_eq!(redeem(&server, &token, "a", PASSWORD).await.status, 400);
    assert_eq!(
        redeem(&server, &token, "bad name", PASSWORD).await.status,
        400
    );
    assert_eq!(redeem(&server, &token, "alice", "short").await.status, 400);
    let malformed = http(
        server.http_addr(),
        "POST",
        "/api/v1/invites/redeem",
        &[("Content-Type", "application/json")],
        "{",
    )
    .await;
    assert_eq!(malformed.status, 400);
    // Refusals do not use up the invitation.
    assert_eq!(redeem(&server, &token, "alice", PASSWORD).await.status, 201);
    server.shutdown().await;
}

#[tokio::test]
async fn username_is_case_insensitive_unique() {
    let (_dir, server) = start_server().await;
    create_user(&server, "alice").await;
    let token = member_invite(&server).await;
    assert_eq!(redeem(&server, &token, "ALICE", PASSWORD).await.status, 409);
    assert_eq!(
        redeem(&server, &token, "alice2", PASSWORD).await.status,
        201
    );
    server.shutdown().await;
}

#[tokio::test]
async fn redeem_is_limited_per_address() {
    let (_dir, server) = start_server().await;
    let unknown = "cd".repeat(32);
    for _ in 0..10 {
        assert_eq!(
            redeem(&server, &unknown, "alice", PASSWORD).await.status,
            404
        );
    }
    let token = member_invite(&server).await;
    assert_eq!(redeem(&server, &token, "alice", PASSWORD).await.status, 429);
    server.shutdown().await;
}

#[tokio::test]
async fn form_redeem_answers_with_a_page() {
    let (_dir, server) = start_server().await;
    let token = member_invite(&server).await;
    let response = http(
        server.http_addr(),
        "POST",
        "/api/v1/invites/redeem",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        &format!("token={token}&username=alice&password=correct+horse+battery"),
    )
    .await;
    assert_eq!(response.status, 201, "{response:?}");
    assert!(
        response
            .header("content-type")
            .unwrap()
            .starts_with("text/html")
    );
    assert!(response.body.contains("alice"));
    // Self-signed certificate: the page shows the fingerprint to check.
    let fingerprint: String = server
        .cert_fingerprint()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert!(
        response
            .body
            .to_ascii_lowercase()
            .replace(':', "")
            .contains(&fingerprint)
    );
    // A link that opens the application with everything but the password filled in.
    let link = format!(
        "vocal://connect?server={}&amp;username=alice&amp;fingerprint={fingerprint}",
        server.local_addr()
    );
    assert!(response.body.contains(&link), "{}", response.body);
    server.shutdown().await;
}

/// Posts the invitation page's form; the values are already encoded.
async fn redeem_form(
    server: &ServerHandle,
    token: &str,
    username: &str,
    password: &str,
) -> Response {
    http(
        server.http_addr(),
        "POST",
        "/api/v1/invites/redeem",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        &format!("token={token}&username={username}&password={password}"),
    )
    .await
}

/// The `<input>` tag of a field of the page.
fn input<'a>(page: &'a str, id: &str) -> &'a str {
    let start = page.find(&format!("<input id=\"{id}\"")).unwrap();
    let rest = &page[start..];
    &rest[..=rest.find('>').unwrap()]
}

/// The field is marked wrong and points to its message, which is the only error of the page.
fn assert_error_at(page: &str, id: &str, message: &str) {
    let field = input(page, id);
    assert!(field.contains("aria-invalid=\"true\""), "{field}");
    assert!(
        field.contains(&format!("aria-describedby=\"{id}-error\"")),
        "{field}"
    );
    assert!(
        page.contains(&format!("id=\"{id}-error\">{message}")),
        "{page}"
    );
    assert_eq!(page.matches("aria-invalid=").count(), 1);
}

#[tokio::test]
async fn error_shows_next_to_its_field() {
    let (_dir, server) = start_server().await;
    create_user(&server, "alice").await;
    let token = member_invite(&server).await;

    let short = redeem_form(&server, &token, "dave", "hunter2").await;
    assert_eq!(short.status, 400);
    assert_error_at(&short.body, "password", "Too short: use at least 10");
    assert!(input(&short.body, "username").contains("value=\"dave\""));
    assert!(!short.body.contains("hunter2"), "the password comes back");

    let long = redeem_form(&server, &token, "dave", &"x".repeat(129)).await;
    assert_eq!(long.status, 400);
    assert_error_at(&long.body, "password", "Too long: use at most 128");

    let name = redeem_form(&server, &token, "d", "correct+horse+battery").await;
    assert_eq!(name.status, 400);
    assert_error_at(&name.body, "username", "Use 3 to 32");
    assert!(!name.body.contains("correct"), "the password comes back");

    let taken = redeem_form(&server, &token, "alice", "correct+horse+battery").await;
    assert_eq!(taken.status, 409);
    assert_error_at(&taken.body, "username", "This username is already taken");

    // A name that someone shows is taken too.
    server
        .db()
        .call(|conn| {
            conn.execute(
                "UPDATE users SET display_name = 'Zoe' WHERE username = 'alice'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let shown = redeem_form(&server, &token, "zoe", "correct+horse+battery").await;
    assert_eq!(shown.status, 409);
    assert_error_at(&shown.body, "username", "This username is already taken");
    server.shutdown().await;
}

#[tokio::test]
async fn invitation_still_works_after_an_error() {
    let (_dir, server) = start_server().await;
    let token = member_invite(&server).await;
    let refused = redeem_form(&server, &token, "dave", "short").await;
    assert_eq!(refused.status, 400);
    // The form that came back holds the same invitation.
    assert!(
        refused
            .body
            .contains(&format!("name=\"token\" value=\"{token}\""))
    );
    let created = redeem_form(&server, &token, "dave", "correct+horse+battery").await;
    assert_eq!(created.status, 201);

    // Used: its own page, without a form.
    let used = redeem_form(&server, &token, "erin", "correct+horse+battery").await;
    assert_eq!(used.status, 404);
    assert!(!used.body.contains("<form"), "{}", used.body);
    // Also with a refused password: no point in correcting it.
    let used = redeem_form(&server, &token, "erin", "short").await;
    assert_eq!(used.status, 404);
    assert!(!used.body.contains("<form"), "{}", used.body);
    server.shutdown().await;
}

#[tokio::test]
async fn submitted_username_is_escaped() {
    let (_dir, server) = start_server().await;
    let token = member_invite(&server).await;
    let page = redeem_form(
        &server,
        &token,
        "%22%3E%3Cscript%3Ealert(1)%3C/script%3E",
        "correct+horse+battery",
    )
    .await;
    assert_eq!(page.status, 400);
    assert!(!page.body.contains("<script"), "{}", page.body);
    assert!(
        page.body
            .contains("value=\"&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\""),
        "{}",
        page.body
    );
    server.shutdown().await;
}

/// The messages of the JSON interface do not follow the page's.
#[tokio::test]
async fn json_errors_are_unchanged() {
    let (_dir, server) = start_server().await;
    create_user(&server, "alice").await;
    let token = member_invite(&server).await;
    for (name, password, status, error) in [
        (
            "a",
            PASSWORD,
            400,
            "Usernames have 3 to 32 characters among a-z, 0-9, '_', '.' and '-'.",
        ),
        ("bob", "short", 400, "Passwords have 10 to 128 characters."),
        (
            "alice",
            PASSWORD,
            409,
            "This username is already taken. Choose another one.",
        ),
    ] {
        let response = redeem(&server, &token, name, password).await;
        assert_eq!(response.status, status);
        assert_eq!(response.body, format!("{{\"error\":\"{error}\"}}"));
    }
    server.shutdown().await;
}

#[tokio::test]
async fn page_loads_nothing() {
    let (_dir, server) = start_server().await;
    let token = member_invite(&server).await;
    let form = get(&server, &format!("/invite/{token}")).await;
    let created = redeem_form(&server, &token, "dave", "correct+horse+battery").await;
    let gone = get(&server, &format!("/invite/{token}")).await;
    assert_eq!((form.status, created.status, gone.status), (200, 201, 404));
    for page in [form, created, gone] {
        let csp = page.header("content-security-policy").unwrap();
        assert!(csp.starts_with("default-src 'none'; style-src 'sha256-"));
        for absent in [
            "<script",
            "<link",
            "<img",
            "<iframe",
            "<object",
            "@import",
            "http://",
            "https://",
            // `url(...)` only refers to a gradient of the page.
            "src=",
            "url(h",
            "url(/",
            "url(\"",
            "url(d",
            // The policy refuses inline style attributes.
            " style=",
            " onclick=",
        ] {
            assert!(!page.body.contains(absent), "{absent} in {}", page.body);
        }
    }
    server.shutdown().await;
}

#[tokio::test]
async fn first_admin_file_created_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    let path = invites::first_admin_path(&dir.path().join("data"));
    let token = first_admin_token(dir.path());
    server.shutdown().await;

    // A restart keeps the same, still valid, invitation.
    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    assert_eq!(first_admin_token(dir.path()), token);

    let response = redeem(&server, &token, "admin", PASSWORD).await;
    assert_eq!(response.status, 201, "{response:?}");
    assert!(!path.exists(), "the file goes once used");
    let admin = server
        .db()
        .call(|conn| accounts::find_by_username(conn, "admin"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(groups_of(&server, admin.id).await, vec![ADMINISTRATOR]);
    server.shutdown().await;

    // With an administrator, no new file.
    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    assert!(!path.exists());
    server.shutdown().await;
}

/// A kept link follows a changed `public_url` (the first start often has the example one).
#[tokio::test]
async fn kept_first_admin_link_uses_the_current_public_url() {
    let dir = tempfile::tempdir().unwrap();
    let db = vocal_server::db::Db::open(&dir.path().join("vocal.db")).unwrap();
    invites::ensure_first_admin(&db, dir.path(), "https://vocal.example.org")
        .await
        .unwrap();
    let path = invites::first_admin_path(dir.path());
    let first = std::fs::read_to_string(&path).unwrap();
    let (_, token) = first.trim().rsplit_once("/invite/").unwrap();

    invites::ensure_first_admin(&db, dir.path(), "http://192.0.2.10:8090")
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap().trim(),
        format!("http://192.0.2.10:8090/invite/{token}")
    );
}

#[tokio::test]
async fn regenerated_first_admin_link_revokes_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    let old = first_admin_token(dir.path());
    server.shutdown().await;
    std::fs::remove_file(invites::first_admin_path(&dir.path().join("data"))).unwrap();

    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    let new = first_admin_token(dir.path());
    assert_ne!(new, old);
    assert_eq!(redeem(&server, &old, "admin", PASSWORD).await.status, 404);
    assert_eq!(redeem(&server, &new, "admin", PASSWORD).await.status, 201);
    server.shutdown().await;
}

#[tokio::test]
async fn first_admin_link_is_revoked_once_an_administrator_exists() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    let token = first_admin_token(dir.path());
    // An administrator made another way (for instance a restored backup).
    accounts::create_user(server.db(), "boss", PASSWORD, &[ADMINISTRATOR])
        .await
        .unwrap();
    server.shutdown().await;

    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    assert!(!invites::first_admin_path(&dir.path().join("data")).exists());
    assert_eq!(redeem(&server, &token, "admin", PASSWORD).await.status, 404);
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn first_admin_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, server) = start_server().await;
    let path = invites::first_admin_path(&dir.path().join("data"));
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    server.shutdown().await;
}

#[tokio::test]
async fn invite_page_has_csp_and_source_link() {
    let (_dir, server) = start_server().await;
    let token = member_invite(&server).await;
    let response = get(&server, &format!("/invite/{token}")).await;
    assert_eq!(response.status, 200);
    let csp = response.header("content-security-policy").unwrap();
    assert!(csp.contains("default-src 'none'"), "{csp}");
    assert!(!csp.contains("unsafe-inline"), "{csp}");
    assert!(!response.body.contains("<script"));
    assert_eq!(response.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert!(response.body.contains("href=\"/source\""));
    assert!(response.body.contains("action=\"/api/v1/invites/redeem\""));

    let source = get(&server, "/source").await;
    assert!((300..400).contains(&source.status));
    let location = source.header("location").unwrap();
    assert!(
        location.starts_with(env!("CARGO_PKG_REPOSITORY")),
        "{location}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn download_is_missing_without_url() {
    let (_dir, server) = start_server().await;
    assert_eq!(get(&server, "/download").await.status, 404);
    server.shutdown().await;
}

#[tokio::test]
async fn download_redirects() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(dir.path());
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("download_url = \"https://vocal.example.org/releases\"\n");
    std::fs::write(&path, text).unwrap();
    let config = vocal_server::Config::load(&path).unwrap();
    let server = vocal_server::start(config, vocal_server::ServerOptions::default())
        .await
        .unwrap();
    let response = get(&server, "/download").await;
    assert!((300..400).contains(&response.status));
    assert_eq!(
        response.header("location"),
        Some("https://vocal.example.org/releases")
    );
    server.shutdown().await;
}

#[tokio::test]
async fn create_invite_requires_manage_users() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut member = Client::login(&endpoint, &server, "member").await;
    let reply = member
        .request(client_message::Body::CreateInvite(pb::CreateInvite {}))
        .await;
    let server_message::Body::Error(error) = reply else {
        panic!("expected an error, got {reply:?}");
    };
    assert_eq!(error.code, pb::ErrorCode::Forbidden as i32);

    accounts::create_user(server.db(), "boss", PASSWORD, &[ADMINISTRATOR])
        .await
        .unwrap();
    let mut admin = Client::login_existing(&endpoint, &server, "boss").await;
    let reply = admin
        .request(client_message::Body::CreateInvite(pb::CreateInvite {}))
        .await;
    let server_message::Body::InviteCreated(created) = reply else {
        panic!("expected InviteCreated, got {reply:?}");
    };
    assert!(created.expires_at_ms > accounts::now_ms());
    let (_, token) = created.url.rsplit_once("/invite/").unwrap();
    assert_eq!(redeem(&server, token, "friend", PASSWORD).await.status, 201);
    let friend = server
        .db()
        .call(|conn| accounts::find_by_username(conn, "friend"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(groups_of(&server, friend.id).await, vec![MEMBER]);
    server.shutdown().await;
}
