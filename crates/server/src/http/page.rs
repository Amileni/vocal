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

/// Where the visitor stands in the three steps shown at the top.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Account,
    /// The account exists: download, then open.
    Application,
}

fn page(title: &str, step: Option<Step>, body: &str) -> String {
    TEMPLATE
        .replace("{{title}}", &escape(title))
        .replacen("{{steps}}", &step.map_or_else(String::new, steps), 1)
        .replacen("{{body}}", body, 1)
}

fn steps(step: Step) -> String {
    let (account, download) = match step {
        Step::Account => (r#"<li aria-current="step"><i>1</i>Account</li>"#, "<li>"),
        Step::Application => (
            r#"<li class="done"><i>✓</i>Account</li>"#,
            r#"<li aria-current="step">"#,
        ),
    };
    format!(
        r#"<ol class="steps">{account}{download}<i>2</i>Download</li><li><i>3</i>Open in vocal</li></ol>"#
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Username,
    Password,
}

/// Why a submitted form comes back, shown under the field.
pub(crate) struct Refusal {
    pub(crate) field: Field,
    pub(crate) message: String,
}

pub(crate) fn username_rule() -> String {
    format!(
        "Use {} to {} characters: lowercase letters, digits, \"_\", \".\" and \"-\".",
        PasswordPolicy::USERNAME_MIN,
        PasswordPolicy::USERNAME_MAX
    )
}

/// The attributes of a field and the line under it: its rule, or why it was refused.
fn described(field: Field, id: &str, hint: &str, refusal: Option<&Refusal>) -> (String, String) {
    match refusal.filter(|r| r.field == field) {
        Some(refusal) => (
            format!(r#"aria-invalid="true" aria-describedby="{id}-error" autofocus"#),
            format!(
                r#"<p class="error" id="{id}-error">{}</p>"#,
                escape(&refusal.message)
            ),
        ),
        None => (
            format!(r#"aria-describedby="{id}-hint""#),
            format!(r#"<p class="hint" id="{id}-hint">{}</p>"#, escape(hint)),
        ),
    }
}

/// The account form of a valid invitation, or the form given back with what was refused. The
/// password is never sent back.
pub(crate) fn invite_form(token_hex: &str, username: &str, refusal: Option<&Refusal>) -> String {
    let (name_attributes, name_line) =
        described(Field::Username, "username", &username_rule(), refusal);
    let password_rule = format!(
        "{} to {} characters.",
        PasswordPolicy::PASSWORD_MIN,
        PasswordPolicy::PASSWORD_MAX
    );
    let (password_attributes, password_line) =
        described(Field::Password, "password", &password_rule, refusal);
    page(
        "Create your account",
        Some(Step::Account),
        &format!(
            r#"<form method="post" action="/api/v1/invites/redeem">
<div class="content">
<h2>You are invited to a vocal server</h2>
<p>Choose a username and a password. You will type them in the vocal application.</p>
<input type="hidden" name="token" value="{token}">
<label for="username">Username</label>
<input id="username" name="username" value="{username}" required autocomplete="username" autocapitalize="none" spellcheck="false" minlength="{umin}" maxlength="{umax}" pattern="[a-z0-9_.\-]+" {name_attributes}>
{name_line}
<label for="password">Password</label>
<input id="password" name="password" type="password" required autocomplete="new-password" minlength="{pmin}" maxlength="{pmax}" {password_attributes}>
{password_line}
</div>
<div class="actions"><button type="submit">Create my account</button></div>
</form>"#,
            token = escape(token_hex),
            username = escape(username),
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
        r#"<p>Download and install the application, for Windows.</p>
<a class="button" href="/download">Download vocal</a>"#
    } else {
        "<p>Install the vocal application (ask the administrator for the download link).</p>"
    };
    let fingerprint_item = fingerprint.map_or_else(String::new, |fp| {
        format!(
            "<dt>Certificate fingerprint (under \"Advanced\")</dt><dd><code>{}</code></dd>",
            escape(fp)
        )
    });
    page(
        "Account created",
        Some(Step::Application),
        &format!(
            r#"<div class="content">
<h2>Your account <code>{user}</code> is ready</h2>
<section><h3><i>2</i>Download</h3>
{download}
</section>
<section><h3><i>3</i>Open in vocal</h3>
<p>Opens the application with this server filled in. Then type your password.</p>
<a class="button" href="{link}">Open in vocal</a>
</section>
</div>
<div class="manual">
<p>If the button does nothing, type these in the application, with your username and password:</p>
<dl>
<dt>Server address</dt><dd><code>{address}</code></dd>
{fingerprint_item}
</dl>
</div>"#,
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
        None,
        &format!(
            r#"<div class="content"><h2>{}</h2><p>{}</p></div>"#,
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
