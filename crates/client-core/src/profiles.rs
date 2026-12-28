//! Profiles: the name an account shows, with its personal message and its picture
//! (`docs/spec/03-protocol.md`, profiles). The server reads them; only the chat is encrypted.

use std::sync::atomic::{AtomicBool, Ordering};

use vocal_e2e::media::is_valid_avatar;
use vocal_protocol::pb::{self, client_message::Body as Out, server_message::Body as In};

use crate::connection::{expect_ok, server_error};
use crate::{Client, ClientError};

/// Accounts asked for in one request, at most.
const MAX_PROFILE_IDS: usize = 100;

/// What changes in the account's profile. `None` is unchanged, an empty value removed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProfileChange {
    /// One line of 80 characters at most.
    pub personal_message: Option<String>,
    /// From [`vocal_e2e::media::prepare_avatar`].
    pub avatar: Option<Vec<u8>>,
    /// One line of 32 characters at most, that nobody else has; empty: the username again.
    pub display_name: Option<String>,
}

impl std::fmt::Debug for ProfileChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileChange")
            .field("personal_message", &self.personal_message.is_some())
            .field("avatar", &self.avatar.as_ref().map(Vec::len))
            .field("display_name", &self.display_name.is_some())
            .finish()
    }
}

/// Whether the server of a connection knows profiles. One from before phase 3.5 answers
/// `BAD_REQUEST` to them: it is then not asked again until the next connection.
#[derive(Debug, Default)]
pub(crate) struct ProfileSupport {
    missing: AtomicBool,
}

impl ProfileSupport {
    /// Sends a well-formed request, which only a server without profiles finds malformed.
    async fn ask(
        &self,
        request: impl Future<Output = Result<In, ClientError>>,
    ) -> Result<In, ClientError> {
        if self.missing.load(Ordering::Acquire) {
            return Err(ClientError::NoProfileSupport);
        }
        match request.await? {
            In::Error(error) if error.code() == pb::ErrorCode::BadRequest => {
                self.missing.store(true, Ordering::Release);
                Err(ClientError::NoProfileSupport)
            }
            In::Error(error) => Err(server_error(error)),
            reply => Ok(reply),
        }
    }
}

/// The name of a picture on the server: its BLAKE3.
pub fn avatar_hash(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

/// The bytes the server gave for a picture, if they are that picture.
fn checked_avatar(hash: [u8; 32], bytes: Vec<u8>) -> Result<Vec<u8>, ClientError> {
    if avatar_hash(&bytes) == hash && is_valid_avatar(&bytes) {
        Ok(bytes)
    } else {
        Err(ClientError::BadAvatar)
    }
}

impl Client {
    /// Changes the account's own profile. The server accepts 5 changes a minute.
    pub async fn set_profile(&self, change: ProfileChange) -> Result<(), ClientError> {
        let session = self.live()?;
        let reply = session
            .request(Out::SetProfile(pb::SetProfile {
                personal_message: change.personal_message,
                avatar: change.avatar,
                display_name: change.display_name,
            }))
            .await?;
        match expect_ok(reply) {
            // A refused message, or a server without profiles? The empty list tells.
            Err(
                refused @ ClientError::Server {
                    code: pb::ErrorCode::BadRequest,
                    ..
                },
            ) => match self.profiles_of(&[]).await {
                Err(missing @ ClientError::NoProfileSupport) => Err(missing),
                _ => Err(refused),
            },
            other => other,
        }
    }

    /// The profiles of these accounts; unknown and disabled ones are left out.
    pub async fn profiles(&self, user_ids: &[u64]) -> Result<Vec<pb::Profile>, ClientError> {
        let mut profiles = Vec::new();
        for ids in user_ids.chunks(MAX_PROFILE_IDS) {
            profiles.extend(self.profiles_of(ids).await?);
        }
        Ok(profiles)
    }

    async fn profiles_of(&self, user_ids: &[u64]) -> Result<Vec<pb::Profile>, ClientError> {
        let session = self.live()?;
        let request = session.request(Out::GetProfiles(pb::GetProfiles {
            user_ids: user_ids.to_vec(),
        }));
        match session.profile_support.ask(request).await? {
            In::Profiles(reply) => Ok(reply.profiles),
            _ => Err(ClientError::Unexpected("expected Profiles")),
        }
    }

    /// The active accounts that may see a channel, connected or not. A server from before this
    /// request answers `BAD_REQUEST`, which says nothing about its other profile requests.
    pub async fn channel_members(&self, channel_id: u64) -> Result<Vec<pb::Profile>, ClientError> {
        let request = Out::ListMembers(pb::ListMembers { channel_id });
        match self.live()?.request(request).await? {
            In::Profiles(reply) => Ok(reply.profiles),
            In::Error(error) => Err(server_error(error)),
            _ => Err(ClientError::Unexpected("expected Profiles")),
        }
    }

    /// The picture of this BLAKE3 hash, checked: [`ClientError::BadAvatar`] when the server
    /// gives something else.
    pub async fn avatar(&self, hash: [u8; 32]) -> Result<Vec<u8>, ClientError> {
        let session = self.live()?;
        let request = session.request(Out::GetAvatar(pb::GetAvatar {
            hash: hash.to_vec(),
        }));
        match session.profile_support.ask(request).await? {
            In::Avatar(avatar) => checked_avatar(hash, avatar.data),
            _ => Err(ClientError::Unexpected("expected Avatar")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn jpeg(side: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
            .encode_image(&image::RgbImage::from_pixel(
                side,
                side,
                image::Rgb([30, 90, 200]),
            ))
            .unwrap();
        out
    }

    #[test]
    fn received_avatar_is_checked() {
        let hash = avatar_hash;
        let good = jpeg(256);
        assert_eq!(checked_avatar(hash(&good), good.clone()).unwrap(), good);
        for (hash, bytes) in [
            // Another picture than the one asked for.
            (hash(b"another"), good),
            // Another size, another type, nothing.
            (hash(&jpeg(255)), jpeg(255)),
            (hash(b"\x89PNG\r\n\x1a\n"), b"\x89PNG\r\n\x1a\n".to_vec()),
            (hash(b""), Vec::new()),
        ] {
            assert!(matches!(
                checked_avatar(hash, bytes),
                Err(ClientError::BadAvatar)
            ));
        }
    }

    #[tokio::test]
    async fn older_server_has_no_profiles() {
        let error = |code: pb::ErrorCode| {
            Ok(In::Error(pb::Error {
                code: code.into(),
                message: String::new(),
            }))
        };
        let support = ProfileSupport::default();
        // Another error says nothing about the server's version.
        assert!(matches!(
            support.ask(async { error(pb::ErrorCode::NotFound) }).await,
            Err(ClientError::Server {
                code: pb::ErrorCode::NotFound,
                ..
            })
        ));
        assert!(matches!(
            support
                .ask(async { Ok(In::Profiles(pb::Profiles::default())) })
                .await,
            Ok(In::Profiles(_))
        ));
        assert!(matches!(
            support
                .ask(async { error(pb::ErrorCode::BadRequest) })
                .await,
            Err(ClientError::NoProfileSupport)
        ));
        // Nothing more is sent on this connection.
        assert!(matches!(
            support.ask(async { panic!("asked again") }).await,
            Err(ClientError::NoProfileSupport)
        ));
    }
}
