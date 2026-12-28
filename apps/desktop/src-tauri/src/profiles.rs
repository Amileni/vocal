//! Profiles on the desktop (T3.5.2): what is known of each account's personal message and
//! picture, the pictures served to the webview by the `vocal-media` protocol, and the changes
//! to the user's own profile. The pictures stay in memory.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;
use vocal_client_core::{ClientError, Crop, E2eError, ProfileChange, avatar_hash, prepare_avatar};
use vocal_protocol::pb;

use crate::commands::CommandError;

/// Pictures kept in memory, at most (16 MiB with the heaviest ones).
const MAX_AVATARS: usize = 256;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// BLAKE3 of a picture, which names it.
pub type AvatarHash = [u8; 32];

/// An account's profile as the interface shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub user_id: u64,
    pub display_name: String,
    pub personal_message: String,
    /// Names the picture in `vocal-media` (`avatar/<this>`); empty without one.
    pub avatar: String,
}

impl From<&pb::Profile> for ProfileView {
    fn from(p: &pb::Profile) -> Self {
        Self {
            user_id: p.user_id,
            display_name: p.display_name.clone(),
            personal_message: p.personal_message.clone(),
            avatar: avatar_name(&p.avatar_hash),
        }
    }
}

impl From<&pb::VoiceState> for ProfileView {
    fn from(m: &pb::VoiceState) -> Self {
        Self {
            user_id: m.user_id,
            display_name: m.display_name.clone(),
            personal_message: m.personal_message.clone(),
            avatar: avatar_name(&m.avatar_hash),
        }
    }
}

/// The name of a picture in `vocal-media`; empty for anything that is not a hash.
pub(crate) fn avatar_name(hash: &[u8]) -> String {
    if hash.len() != size_of::<AvatarHash>() {
        return String::new();
    }
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_avatar_name(name: &str) -> Option<AvatarHash> {
    if name.len() != 2 * size_of::<AvatarHash>() || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut hash = AvatarHash::default();
    for (byte, digits) in hash.iter_mut().zip(name.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
    }
    Some(hash)
}

/// A `vocal-media` path of a profile picture: `/avatar/<hash>`.
pub fn parse_avatar_path(path: &str) -> Option<AvatarHash> {
    parse_avatar_name(path.trim_start_matches('/').strip_prefix("avatar/")?)
}

/// What becomes of the user's own picture.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AvatarChange {
    Remove,
    /// One of the drawings that come with vocal ([`DRAWINGS`]).
    Drawing {
        name: String,
    },
    /// A picture from [`crate::Core::crop_avatar`], which named it.
    Picture {
        avatar: String,
    },
}

/// A change of the user's own profile; an absent field is unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProfileRequest {
    pub personal_message: Option<String>,
    pub avatar: Option<AvatarChange>,
    pub display_name: Option<String>,
}

macro_rules! drawings {
    ($($name:literal),+ $(,)?) => {
        [$(($name, include_bytes!(concat!("../../../../assets/avatars/", $name, ".jpg")))),+]
    };
}

/// Pictures for those who have none at hand.
pub const DRAWINGS: [(&str, &[u8]); 8] = drawings![
    "moon", "cactus", "cassette", "plane", "gamepad", "tea", "light", "vinyl"
];

/// Reads the `x,y,side` of a crop.
pub fn parse_crop(text: &str) -> Option<Crop> {
    let mut parts = text.split(',').map(str::parse);
    let (x, y, side) = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    parts.next().is_none().then_some(Crop { x, y, side })
}

/// Empty: being fetched. `None`: the server gave something that is not shown.
type AvatarCell = Arc<OnceCell<Option<Arc<Vec<u8>>>>>;

/// The pictures already received, each fetched once.
#[derive(Default)]
struct AvatarCache {
    cells: HashMap<AvatarHash, AvatarCell>,
    order: VecDeque<AvatarHash>,
}

impl AvatarCache {
    fn cell(&mut self, hash: AvatarHash) -> AvatarCell {
        self.order.retain(|h| *h != hash);
        self.order.push_back(hash);
        let cell = self.cells.entry(hash).or_default().clone();
        while self.order.len() > MAX_AVATARS {
            if let Some(oldest) = self.order.pop_front() {
                self.cells.remove(&oldest);
            }
        }
        cell
    }
}

/// The profiles of the current connection.
#[derive(Default)]
pub(crate) struct Profiles {
    known: Mutex<HashMap<u64, ProfileView>>,
    /// Accounts the server was asked about: one it left out is not asked again.
    asked: Mutex<BTreeSet<u64>>,
    avatars: Mutex<AvatarCache>,
}

impl Profiles {
    /// Signed out: forgets everything.
    pub(crate) fn reset(&self) {
        self.reconnected();
        *lock(&self.avatars) = AvatarCache::default();
    }

    /// A new connection to the same server: profiles may have changed meanwhile, pictures are
    /// named after their content.
    pub(crate) fn reconnected(&self) {
        lock(&self.known).clear();
        lock(&self.asked).clear();
    }

    pub(crate) fn learn(&self, profile: ProfileView) {
        lock(&self.known).insert(profile.user_id, profile);
    }

    /// The accounts of `user_ids` to ask the server about.
    pub(crate) fn missing(&self, user_ids: &[u64]) -> Vec<u64> {
        let known = lock(&self.known);
        let asked = lock(&self.asked);
        let wanted: BTreeSet<u64> = user_ids.iter().copied().collect();
        wanted
            .into_iter()
            .filter(|id| *id != 0 && !known.contains_key(id) && !asked.contains(id))
            .collect()
    }

    pub(crate) fn answered(&self, user_ids: &[u64]) {
        lock(&self.asked).extend(user_ids);
    }

    pub(crate) fn of(&self, user_ids: &[u64]) -> Vec<ProfileView> {
        let known = lock(&self.known);
        let wanted: BTreeMap<u64, &ProfileView> = user_ids
            .iter()
            .filter_map(|id| Some((*id, known.get(id)?)))
            .collect();
        wanted.into_values().cloned().collect()
    }

    /// A picture, fetched if it is not here yet; those who ask meanwhile wait for the same
    /// answer. A failed fetch is tried again at the next request.
    pub(crate) async fn avatar<F>(
        &self,
        hash: AvatarHash,
        fetch: impl FnOnce() -> F,
    ) -> Result<Arc<Vec<u8>>, CommandError>
    where
        F: Future<Output = Result<Vec<u8>, ClientError>>,
    {
        let cell = lock(&self.avatars).cell(hash);
        let picture = cell
            .get_or_try_init(|| async {
                match fetch().await {
                    Ok(bytes) => Ok(Some(Arc::new(bytes))),
                    Err(ClientError::BadAvatar) => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .await?;
        picture.clone().ok_or_else(|| ClientError::BadAvatar.into())
    }

    /// Makes a profile picture and keeps it, to be shown and then sent; returns its name.
    pub(crate) fn crop(&self, bytes: &[u8], crop: Crop) -> Result<String, CommandError> {
        let picture = prepare_avatar(bytes, crop).map_err(|error| match error {
            E2eError::Malformed => CommandError::Invalid(
                "this file is not a JPEG, PNG, WebP or GIF picture that vocal can read".to_owned(),
            ),
            E2eError::ImageTooLarge => {
                CommandError::Invalid("this picture has too many pixels".to_owned())
            }
            other => CommandError::Invalid(other.to_string()),
        })?;
        Ok(self.keep(picture))
    }

    fn keep(&self, picture: Vec<u8>) -> String {
        let hash = avatar_hash(&picture);
        let cell = lock(&self.avatars).cell(hash);
        // Already there: the same bytes.
        let _ = cell.set(Some(Arc::new(picture)));
        avatar_name(&hash)
    }

    /// What to send for a change; a new picture is kept, so it is not downloaded back.
    pub(crate) fn change(&self, request: ProfileRequest) -> Result<ProfileChange, CommandError> {
        let avatar = match request.avatar {
            None => None,
            Some(AvatarChange::Remove) => Some(Vec::new()),
            Some(AvatarChange::Drawing { name }) => {
                let (_, bytes) = DRAWINGS
                    .iter()
                    .find(|(known, _)| *known == name)
                    .ok_or_else(|| CommandError::Invalid("unknown drawing".to_owned()))?;
                self.keep(bytes.to_vec());
                Some(bytes.to_vec())
            }
            Some(AvatarChange::Picture { avatar }) => {
                let kept = parse_avatar_name(&avatar)
                    .and_then(|hash| lock(&self.avatars).cells.get(&hash).cloned())
                    .and_then(|cell| cell.get().cloned().flatten())
                    .ok_or_else(|| CommandError::Invalid("choose the picture again".to_owned()))?;
                Some(kept.as_ref().clone())
            }
        };
        Ok(ProfileChange {
            personal_message: request.personal_message,
            avatar,
            display_name: request.display_name,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn each_picture_is_fetched_once() {
        let profiles = Profiles::default();
        let fetches = AtomicUsize::new(0);
        let hash = [7; 32];
        let ask = || {
            profiles.avatar(hash, || async {
                fetches.fetch_add(1, Ordering::Relaxed);
                tokio::task::yield_now().await;
                Ok(b"picture".to_vec())
            })
        };
        // Ten members show it at the same time.
        let (a, b, c, d, e, f, g, h, i, j) = tokio::join!(
            ask(),
            ask(),
            ask(),
            ask(),
            ask(),
            ask(),
            ask(),
            ask(),
            ask(),
            ask()
        );
        for shown in [a, b, c, d, e, f, g, h, i, j] {
            assert_eq!(shown.unwrap().as_slice(), b"picture");
        }
        ask().await.unwrap();
        assert_eq!(fetches.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_failed_fetch_is_tried_again_but_a_bad_picture_is_not() {
        let profiles = Profiles::default();
        let hash = [1; 32];
        assert!(
            profiles
                .avatar(hash, || async { Err(ClientError::Timeout) })
                .await
                .is_err()
        );
        profiles
            .avatar(hash, || async { Ok(vec![1]) })
            .await
            .unwrap();
        let bad = [2; 32];
        for _ in 0..2 {
            let mut asked = false;
            let shown = profiles
                .avatar(bad, || {
                    asked = true;
                    async { Err(ClientError::BadAvatar) }
                })
                .await;
            assert!(shown.is_err());
            if !asked {
                return;
            }
        }
        panic!("a bad picture was fetched twice");
    }

    #[tokio::test]
    async fn the_oldest_pictures_leave_the_cache() {
        let profiles = Profiles::default();
        let hash = |n: usize| {
            let mut hash = [0; 32];
            hash[..8].copy_from_slice(&n.to_le_bytes());
            hash
        };
        for n in 0..=MAX_AVATARS {
            profiles
                .avatar(hash(n), || async { Ok(vec![0]) })
                .await
                .unwrap();
        }
        let avatars = lock(&profiles.avatars);
        assert_eq!(avatars.cells.len(), MAX_AVATARS);
        assert!(!avatars.cells.contains_key(&hash(0)));
        assert!(avatars.cells.contains_key(&hash(MAX_AVATARS)));
    }

    #[test]
    fn avatar_paths_hold_a_hash() {
        let name = avatar_name(&[0xAB; 32]);
        assert_eq!(name, "ab".repeat(32));
        assert_eq!(
            parse_avatar_path(&format!("/avatar/{name}")),
            Some([0xAB; 32])
        );
        assert_eq!(avatar_name(&[1; 31]), "");
        for path in [
            "/avatar/",
            "/avatar/ab",
            "/12/0/thumb",
            &format!("/avatar/{name}/x"),
            &format!("/avatar/{}", "+a".repeat(32)),
            &format!("/avatar/{}é", "a".repeat(62)),
        ] {
            assert_eq!(parse_avatar_path(path), None, "{path}");
        }
    }

    #[test]
    fn crops_are_three_numbers() {
        assert_eq!(
            parse_crop("1,20,300"),
            Some(Crop {
                x: 1,
                y: 20,
                side: 300
            })
        );
        for text in ["", "1,2", "1,2,3,4", "-1,2,3", "1.5,2,3", "a,b,c"] {
            assert_eq!(parse_crop(text), None, "{text}");
        }
    }

    #[test]
    fn drawings_can_be_sent_as_they_are() {
        let profiles = Profiles::default();
        for (name, bytes) in DRAWINGS {
            assert!(vocal_client_core::is_valid_avatar(bytes), "{name}");
            let change = profiles
                .change(ProfileRequest {
                    avatar: Some(AvatarChange::Drawing {
                        name: name.to_owned(),
                    }),
                    ..ProfileRequest::default()
                })
                .unwrap();
            assert_eq!(change.avatar.as_deref(), Some(bytes));
            assert_eq!(change.personal_message, None);
        }
    }

    #[test]
    fn only_a_prepared_picture_is_sent() {
        let profiles = Profiles::default();
        let request = |avatar: &str| ProfileRequest {
            avatar: Some(AvatarChange::Picture {
                avatar: avatar.to_owned(),
            }),
            ..ProfileRequest::default()
        };
        assert!(profiles.change(request(&"ab".repeat(32))).is_err());
        assert!(profiles.change(request("../x")).is_err());
        let name = profiles
            .crop(
                DRAWINGS[0].1,
                Crop {
                    x: 0,
                    y: 0,
                    side: 128,
                },
            )
            .unwrap();
        let sent = profiles.change(request(&name)).unwrap().avatar.unwrap();
        assert!(vocal_client_core::is_valid_avatar(&sent));
        assert!(
            profiles
                .crop(
                    b"not a picture",
                    Crop {
                        x: 0,
                        y: 0,
                        side: 1
                    }
                )
                .is_err()
        );
    }
}
