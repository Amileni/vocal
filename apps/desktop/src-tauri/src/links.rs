//! `vocal://connect?...` links from the invitation page: they fill in the sign-in form.
//!
//! A link never signs in by itself and never carries a password or a token; the user still
//! types the password and presses "Connect".

use std::sync::Mutex;

use serde::Serialize;
use vocal_client_core::parse_fingerprint;

/// Name of the event that carries an [`OpenLink`] to the sign-in form.
pub const EVENT: &str = "vocal:open-link";

/// What a link fills in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenLink {
    pub server: String,
    pub username: String,
    /// Empty for a server with a public certificate.
    pub fingerprint: String,
}

/// The link the application was opened with, until the sign-in form takes it.
#[derive(Default)]
pub struct Pending(pub Mutex<Option<OpenLink>>);

/// Reads a `vocal://connect` link; `None` for anything else or any malformed value.
pub fn parse(link: &str) -> Option<OpenLink> {
    let url = url::Url::parse(link).ok()?;
    if url.scheme() != "vocal" || url.host_str() != Some("connect") {
        return None;
    }
    let (mut server, mut username, mut fingerprint) = (None, None, None);
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "server" => &mut server,
            "username" => &mut username,
            "fingerprint" => &mut fingerprint,
            _ => continue,
        };
        if slot.is_some() {
            return None;
        }
        *slot = Some(value.into_owned());
    }
    let server = server.filter(|s| valid_server(s))?;
    let username = username.filter(|u| valid_username(u))?;
    let fingerprint = match fingerprint {
        Some(f) => {
            parse_fingerprint(&f)?;
            f.to_ascii_lowercase()
        }
        None => String::new(),
    };
    Some(OpenLink {
        server,
        username,
        fingerprint,
    })
}

/// `host:port`, a bracketed IPv6 address allowed, nothing that could hide another field.
fn valid_server(server: &str) -> bool {
    let Some((host, port)) = server.rsplit_once(':') else {
        return false;
    };
    !host.is_empty()
        && server.len() <= 255
        && port.parse::<u16>().is_ok_and(|p| p != 0)
        && server
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b))
}

/// The characters the server accepts in usernames.
fn valid_username(username: &str) -> bool {
    (3..=32).contains(&username.len())
        && username
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "ce0f2323c792679fd07e7aff20fdd2fb0642dd84f03c7fca53642e8c51e987de";

    #[test]
    fn reads_the_invitation_page_link() {
        let link = format!(
            "vocal://connect?server=vocal.example.org:4433&username=alice&fingerprint={FP}"
        );
        assert_eq!(
            parse(&link),
            Some(OpenLink {
                server: "vocal.example.org:4433".to_owned(),
                username: "alice".to_owned(),
                fingerprint: FP.to_owned(),
            })
        );
    }

    #[test]
    fn fingerprint_is_optional_and_ipv6_is_decoded() {
        let link = parse("vocal://connect/?server=%5B2001:db8::1%5D:4433&username=a.b").unwrap();
        assert_eq!(link.server, "[2001:db8::1]:4433");
        assert_eq!(link.fingerprint, "");
    }

    #[test]
    fn refuses_anything_else() {
        for link in [
            "https://connect?server=vocal.example.org:4433&username=alice",
            "vocal://other?server=vocal.example.org:4433&username=alice",
            "vocal://connect?username=alice",
            "vocal://connect?server=vocal.example.org&username=alice",
            "vocal://connect?server=vocal.example.org:0&username=alice",
            "vocal://connect?server=a%20b:4433&username=alice",
            "vocal://connect?server=vocal.example.org:4433&username=Alice",
            "vocal://connect?server=vocal.example.org:4433&username=alice&fingerprint=abc",
            "vocal://connect?server=vocal.example.org:4433&username=alice&username=bob",
            "not a link",
        ] {
            assert_eq!(parse(link), None, "{link}");
        }
    }

    #[test]
    fn ignores_unknown_fields_such_as_a_password() {
        let link = parse("vocal://connect?server=vocal.example.org:4433&username=alice&password=x")
            .unwrap();
        assert_eq!(link.username, "alice");
    }
}
