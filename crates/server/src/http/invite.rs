//! `GET /invite/{token}` and `POST /api/v1/invites/redeem`.
//!
//! The page works without any script: its form posts `application/x-www-form-urlencoded` and
//! gets HTML back. Other clients post JSON and get JSON back.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{ConnectInfo, Form, FromRequest, Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use super::{HttpState, client_ip, page};
use crate::accounts::now_ms;
use crate::auth::{self, AuthError, PasswordPolicy};
use crate::invites::{self, RedeemError};

/// Shows the account form, or why the invitation cannot be used.
pub(super) async fn page(
    State(state): State<Arc<HttpState>>,
    Path(token): Path<String>,
) -> Response {
    let Some(token) = invites::parse_token(&token) else {
        return invalid_page();
    };
    let hash = auth::token_hash(&token);
    match state
        .db
        .call(move |conn| invites::is_valid(conn, &hash, now_ms()))
        .await
    {
        Ok(true) => Html(page::invite_form(&invites::token_hex(&token), "", None)).into_response(),
        Ok(false) => invalid_page(),
        Err(error) => {
            warn!(%error, "database error on the invitation page");
            unavailable_page()
        }
    }
}

fn invalid_page() -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(page::error(
            "Invitation not valid",
            "This invitation does not exist, was already used or has expired. Ask for a new one.",
        )),
    )
        .into_response()
}

fn unavailable_page() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Html(page::error(
            "Server unavailable",
            "The server cannot answer right now. Try again in a moment.",
        )),
    )
        .into_response()
}

#[derive(Deserialize)]
pub(super) struct RedeemRequest {
    token: String,
    username: String,
    password: String,
}

#[derive(Serialize)]
struct Created {
    user_id: u64,
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
}

/// The outcome of a redemption, before it is written as JSON or HTML.
enum Outcome {
    Created {
        user_id: u64,
        username: String,
    },
    Refused(StatusCode, String),
    /// The username or the password: the page gives the form back.
    Field(StatusCode, FieldError),
}

/// Why a field was refused.
enum FieldError {
    Policy(AuthError),
    PasswordTooShort,
    UsernameTaken,
}

const USERNAME_TAKEN: &str = "This username is already taken. Choose another one.";

impl FieldError {
    /// For JSON clients.
    fn message(&self) -> String {
        match self {
            FieldError::Policy(error) => policy_message(error),
            FieldError::PasswordTooShort => policy_message(&AuthError::InvalidPassword),
            FieldError::UsernameTaken => USERNAME_TAKEN.to_owned(),
        }
    }

    /// For the page, under the field.
    fn on_page(&self) -> page::Refusal {
        let (field, message) = match self {
            FieldError::PasswordTooShort => (
                page::Field::Password,
                format!(
                    "Too short: use at least {} characters.",
                    PasswordPolicy::PASSWORD_MIN
                ),
            ),
            FieldError::Policy(AuthError::InvalidPassword) => (
                page::Field::Password,
                format!(
                    "Too long: use at most {} characters.",
                    PasswordPolicy::PASSWORD_MAX
                ),
            ),
            FieldError::Policy(_) => (page::Field::Username, page::username_rule()),
            FieldError::UsernameTaken => (page::Field::Username, USERNAME_TAKEN.to_owned()),
        };
        page::Refusal { field, message }
    }
}

/// Creates the account of an invitation. JSON in, JSON out; a form in, a page out.
pub(super) async fn redeem(
    State(state): State<Arc<HttpState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let ip = client_ip(peer, request.headers(), &state.trusted_proxies);
    let json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    let parsed = if json {
        Json::<RedeemRequest>::from_request(request, &())
            .await
            .map(|Json(r)| r)
            .ok()
    } else {
        Form::<RedeemRequest>::from_request(request, &())
            .await
            .map(|Form(r)| r)
            .ok()
    };

    // What the form gives back after an error; never the password.
    let mut submitted = None;
    let outcome = if !state
        .redeem_limiter()
        .try_begin(ip, "", std::time::Instant::now())
    {
        Outcome::Refused(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many attempts from this address. Try again in a minute.".to_owned(),
        )
    } else {
        match parsed {
            Some(request) => {
                if !json {
                    submitted = Some((request.token.clone(), request.username.clone()));
                }
                redeem_request(&state, request).await
            }
            None => Outcome::Refused(StatusCode::BAD_REQUEST, "Malformed request.".to_owned()),
        }
    };

    match (outcome, json) {
        (Outcome::Created { user_id, .. }, true) => {
            (StatusCode::CREATED, Json(Created { user_id })).into_response()
        }
        (Outcome::Created { username, .. }, false) => (
            StatusCode::CREATED,
            Html(page::account_created(
                &username,
                &state.server_address,
                state.fingerprint.as_deref(),
                !state.download_url.is_empty(),
            )),
        )
            .into_response(),
        (Outcome::Field(status, error), true) => (
            status,
            Json(ErrorBody {
                error: error.message(),
            }),
        )
            .into_response(),
        (Outcome::Field(status, error), false) => {
            let (token, username) = submitted.unwrap_or_default();
            let form = page::invite_form(&token, &username, Some(&error.on_page()));
            (status, Html(form)).into_response()
        }
        (Outcome::Refused(status, error), true) => {
            (status, Json(ErrorBody { error })).into_response()
        }
        (Outcome::Refused(status, error), false) => {
            (status, Html(page::error("Account not created", &error))).into_response()
        }
    }
}

async fn redeem_request(state: &HttpState, request: RedeemRequest) -> Outcome {
    let invalid = || Outcome::Refused(StatusCode::NOT_FOUND, RedeemError::Invalid.to_string());
    let Some(token) = invites::parse_token(&request.token) else {
        return invalid();
    };
    let hash = auth::token_hash(&token);
    // First, so that a used invitation says so whatever the fields hold, and an invalid token never
    // costs a password hash.
    match state
        .db
        .call(move |conn| invites::is_valid(conn, &hash, now_ms()))
        .await
    {
        Ok(true) => {}
        Ok(false) => return invalid(),
        Err(error) => return internal(&error),
    }
    // Usernames are compared without case; they are stored in lowercase.
    let username = request.username.to_ascii_lowercase();
    if let Err(error) = PasswordPolicy::check_username(&username) {
        return Outcome::Field(StatusCode::BAD_REQUEST, FieldError::Policy(error));
    }
    if let Err(error) = PasswordPolicy::check_password(&request.password) {
        let short = request.password.chars().count() < PasswordPolicy::PASSWORD_MIN;
        let error = if short {
            FieldError::PasswordTooShort
        } else {
            FieldError::Policy(error)
        };
        return Outcome::Field(StatusCode::BAD_REQUEST, error);
    }
    let password_hash = {
        let Ok(_permit) = state.hashing.acquire().await else {
            return Outcome::Refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "Server stopping.".to_owned(),
            );
        };
        let password = request.password;
        match tokio::task::spawn_blocking(move || auth::hash_password(&password)).await {
            Ok(Ok(hash)) => hash,
            Ok(Err(error)) => return internal(&error),
            Err(error) => return internal(&error),
        }
    };
    let name = username.clone();
    let redeemed = state
        .db
        .call(move |conn| {
            Ok(invites::redeem(
                conn,
                &hash,
                &name,
                &password_hash,
                now_ms(),
            ))
        })
        .await;
    match redeemed {
        Ok(Ok(user_id)) => {
            info!(user_id, "account created from an invitation");
            if let Err(error) = invites::forget_first_admin(&state.data_dir, &token) {
                warn!(%error, "cannot delete the first administrator file");
            }
            Outcome::Created { user_id, username }
        }
        Ok(Err(RedeemError::Invalid)) => invalid(),
        Ok(Err(RedeemError::UsernameTaken)) => {
            Outcome::Field(StatusCode::CONFLICT, FieldError::UsernameTaken)
        }
        Ok(Err(RedeemError::Db(error))) | Err(error) => internal(&error),
    }
}

fn policy_message(error: &AuthError) -> String {
    let mut message = error.to_string();
    if let Some(first) = message.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    message.push('.');
    message
}

fn internal(error: &dyn std::fmt::Display) -> Outcome {
    warn!(%error, "cannot redeem an invitation");
    Outcome::Refused(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The server could not create the account.".to_owned(),
    )
}
