//! The invitation page: static HTML with inline CSS, no script, no remote content.

use std::sync::OnceLock;

use crate::auth::PasswordPolicy;

const TEMPLATE: &str = include_str!("../../assets/invite.html");

/// `Content-Security-Policy` of every response: nothing but the page's own inline style.
pub(crate) fn content_security_policy() -> &'static str {
    static CSP: OnceLock<String> = OnceLock::new();
    CSP.get_or_init(|| {
        let style = TEMPLATE
            .split_once("<style>")
            .and_then(|(_, rest)| rest.split_once("</style>"))
            .map_or("", |(style, _)| style);
        let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, style.as_bytes());
        format!(
            "default-src 'none'; style-src 'sha256-{}'; form-action 'self'; base-uri 'none'; \
             frame-ancestors 'none'",
            base64(digest.as_ref())
        )
    })
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                let index = usize::try_from((n >> shift) & 63).unwrap_or(0);
                out.push(char::from(ALPHABET.get(index).copied().unwrap_or(b'A')));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Escapes text for HTML content and attribute values.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn page(title: &str, body: &str) -> String {
    TEMPLATE
        .replacen("{{title}}", &escape(title), 1)
        .replacen("{{body}}", body, 1)
}

/// The account form of a valid invitation.
pub(crate) fn invite_form(token_hex: &str) -> String {
    page(
        "Create your account",
        &format!(
            r#"<h1>You are invited to a vocal server</h1>
<p>Choose a username and a password. You will type them in the vocal application.</p>
<form method="post" action="/api/v1/invites/redeem">
<input type="hidden" name="token" value="{token}">
<label for="username">Username</label>
<input id="username" name="username" required autocomplete="username" minlength="{umin}" maxlength="{umax}" pattern="[a-z0-9_.\-]+">
<p class="hint">{umin} to {umax} characters: lowercase letters, digits, "_", "." and "-".</p>
<label for="password">Password</label>
<input id="password" name="password" type="password" required autocomplete="new-password" minlength="{pmin}" maxlength="{pmax}">
<p class="hint">{pmin} to {pmax} characters.</p>
<button type="submit">Create my account</button>
</form>"#,
            token = escape(token_hex),
            umin = PasswordPolicy::USERNAME_MIN,
            umax = PasswordPolicy::USERNAME_MAX,
            pmin = PasswordPolicy::PASSWORD_MIN,
            pmax = PasswordPolicy::PASSWORD_MAX,
        ),
    )
}

/// What to do once the account exists.
pub(crate) fn account_created(
    username: &str,
    server_address: &str,
    fingerprint: Option<&str>,
    download: bool,
) -> String {
    let download = if download {
        r#"<li>Download and install the application.<br><a class="button" href="/download">Download vocal</a></li>"#
            .to_owned()
    } else {
        "<li>Install the vocal application (ask the administrator for the download link).</li>"
            .to_owned()
    };
    let fingerprint_item = fingerprint.map_or_else(String::new, |fp| {
        format!(
            "<li>Certificate fingerprint (under \"Advanced\"): <code>{}</code></li>",
            escape(fp)
        )
    });
    page(
        "Account created",
        &format!(
            r#"<h1>Your account <code>{user}</code> is ready</h1>
<ol>
{download}
<li>Open the application with this server filled in, then type your password:<br><a class="button" href="{link}">Open in vocal</a></li>
</ol>
<p>If the button does nothing, type these in the application:</p>
<ul>
<li>Server address: <code>{address}</code></li>
{fingerprint_item}
<li>Your username and password.</li>
</ul>"#,
            user = escape(username),
            link = escape(&open_link(server_address, username, fingerprint)),
            address = escape(server_address),
        ),
    )
}

/// `vocal://connect?server=…&username=…[&fingerprint=…]`: opens the application with the
/// sign-in form filled in. Never a password or a token: the link can stay in a history.
pub(crate) fn open_link(server_address: &str, username: &str, fingerprint: Option<&str>) -> String {
    let mut link = format!(
        "vocal://connect?server={}&username={}",
        query_value(server_address),
        query_value(username)
    );
    if let Some(fingerprint) = fingerprint {
        link.push_str("&fingerprint=");
        link.push_str(&query_value(fingerprint));
    }
    link
}

/// Percent-encodes everything but unreserved characters and `:` (host:port).
fn query_value(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// An error page with its explanation.
pub(crate) fn error(title: &str, message: &str) -> String {
    page(
        title,
        &format!(
            r#"<h1>{}</h1><p class="error">{}</p>"#,
            escape(title),
            escape(message)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn open_links_encode_their_values() {
        assert_eq!(
            open_link("vocal.example.org:4433", "alice", None),
            "vocal://connect?server=vocal.example.org:4433&username=alice"
        );
        assert_eq!(
            open_link("[2001:db8::1]:4433", "a.b", Some("ab01")),
            "vocal://connect?server=%5B2001:db8::1%5D:4433&username=a.b&fingerprint=ab01"
        );
    }

    #[test]
    fn values_are_escaped() {
        assert_eq!(
            escape(r#"<a href="x">'&"#),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;"
        );
        let page = account_created("<b>", "vocal.example.org:4433", Some("<fp>"), true);
        assert!(!page.contains("<b>") && !page.contains("<fp>"));
    }

    #[test]
    fn csp_has_the_style_hash() {
        let csp = content_security_policy();
        assert!(
            csp.starts_with("default-src 'none'; style-src 'sha256-"),
            "{csp}"
        );
        assert!(!csp.contains("script"), "{csp}");
    }
}
