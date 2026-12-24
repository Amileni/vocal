//! The account's identity on this device (`06-security.md`): created on the first device,
//! unlocked with the chat password (or the recovery phrase of an older account) on the
//! others, reset when both are lost; and the identity changes of other accounts.

use std::fmt;

use tracing::{info, warn};
use vocal_e2e::{AccountSecret, AccountSecrets, ChatPassword, E2eError, RecoveryPhrase};
use vocal_protocol::pb::{self, client_message::Body as Out, server_message::Body as In};

use crate::chat::{ChatState, IdentityStatus, Own, key32};
use crate::connection::{Credentials, expect_ok, server_error};
use crate::{ClientError, ClientEvent};

/// Whether the account has a chat password, from [`crate::Client::chat_password`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordStatus {
    /// The chat password unlocks a new device.
    Set,
    /// An account of 0.3.0-rc.1, with a recovery phrase only.
    PhraseOnly,
    /// The server is too old to keep a chat password.
    Unsupported,
}

/// Recognizes the password this client signed in with, without keeping it: the server
/// receives that one, so it must not protect the chat.
pub(crate) struct LoginPassword {
    key: [u8; 32],
    digest: blake3::Hash,
}

impl LoginPassword {
    /// `None` for a sign-in with a token, or without randomness.
    pub(crate) fn of(credentials: &Credentials) -> Option<Self> {
        let Credentials::Password { password, .. } = credentials else {
            return None;
        };
        let mut key = [0u8; 32];
        aws_lc_rs::rand::fill(&mut key).ok()?;
        Some(Self {
            key,
            digest: blake3::keyed_hash(&key, password.as_bytes()),
        })
    }

    fn is(&self, password: &str) -> bool {
        blake3::keyed_hash(&self.key, password.as_bytes()) == self.digest
    }
}

impl fmt::Debug for LoginPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LoginPassword(redacted)")
    }
}

/// The key derivations are slow on purpose: off the async threads.
async fn slow<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, E2eError> + Send + 'static,
) -> Result<T, ClientError> {
    Ok(tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ClientError::Unexpected("key derivation stopped"))??)
}

/// A new account secret: its keys, and itself sealed with `password`.
async fn new_secret(
    password: ChatPassword,
    user_id: u64,
) -> Result<(AccountSecrets, Vec<u8>), ClientError> {
    slow(move || {
        let secret = AccountSecret::generate()?;
        Ok((secret.derive()?, secret.seal(&password, user_id)?))
    })
    .await
}

impl ChatState {
    /// The account's identity key on the server, if it has one.
    async fn server_identity(&mut self, user_id: u64) -> Result<Option<[u8; 32]>, ClientError> {
        let reply = self
            .request(Out::GetIdentities(pb::GetIdentities {
                user_ids: vec![user_id],
            }))
            .await?;
        match reply {
            In::Identities(identities) => identities
                .identities
                .into_iter()
                .find(|i| i.user_id == user_id)
                .map(|i| key32(&i.public_key))
                .transpose(),
            In::Error(error) => Err(server_error(error)),
            _ => Err(ClientError::Unexpected("expected Identities")),
        }
    }

    /// Compares what this device holds with the server's identity for the account.
    pub(crate) async fn check_identity(&mut self) -> Result<IdentityStatus, ClientError> {
        let user_id = self.user_id()?;
        let Some(server_key) = self.server_identity(user_id).await? else {
            return Ok(IdentityStatus::NeedsSetup);
        };
        let certified = self
            .device
            .certificate()
            .is_some_and(|c| c.user_id == user_id);
        match &self.own {
            Some(own) if own.user_id == user_id && own.public_key == server_key && certified => {
                Ok(IdentityStatus::Ready)
            }
            Some(own) if own.user_id == user_id => {
                // Reset elsewhere: this device was revoked with the old identity.
                info!("the account's identity changed: this device must be unlocked again");
                self.forget_own()?;
                Ok(IdentityStatus::NeedsRecovery)
            }
            _ => Ok(IdentityStatus::NeedsRecovery),
        }
    }

    /// Drops the identity this device held, and its revoked signature key with it.
    fn forget_own(&mut self) -> Result<(), ClientError> {
        self.own = None;
        self.save_own()?;
        self.device.new_signing_key()?;
        Ok(())
    }

    /// `RegisterDevice` with the device's certificate. `Ok(false)`: the server revoked this
    /// device, which now needs the chat password again.
    pub(crate) async fn register_device(&mut self) -> Result<bool, ClientError> {
        let certificate = self
            .device
            .certificate()
            .ok_or(ClientError::IdentityNotReady(IdentityStatus::NeedsRecovery))?;
        let reply = self
            .request(Out::RegisterDevice(pb::RegisterDevice {
                certificate: prost::Message::encode_to_vec(certificate),
                name: self.device_name.clone(),
            }))
            .await?;
        match reply {
            In::DeviceRegistered(_) => Ok(true),
            In::Error(error) if error.code() == pb::ErrorCode::Forbidden => {
                warn!("this device was revoked");
                self.forget_own()?;
                self.set_status(IdentityStatus::NeedsRecovery);
                self.emit(ClientEvent::IdentityNeeded(IdentityStatus::NeedsRecovery))
                    .await;
                Ok(false)
            }
            In::Error(error) => Err(server_error(error)),
            _ => Err(ClientError::Unexpected("expected DeviceRegistered")),
        }
    }

    /// Keeps the account's secrets and certifies this device with them.
    fn adopt(&mut self, secrets: &AccountSecrets) -> Result<(), ClientError> {
        let user_id = self.user_id()?;
        let public_key = secrets.identity.public_key();
        let certificate = secrets.identity.certify(&self.device.public_key(), user_id);
        self.device.set_certificate(certificate)?;
        self.own = Some(Own {
            user_id,
            public_key,
            backup_key: secrets.backup_key.clone(),
            secret: Some(secrets.secret.clone()),
        });
        self.save_own()?;
        self.book.insert(user_id, public_key);
        self.pending.remove(&user_id);
        self.save_keys()
    }

    /// Registers the device certified by `secrets`; a device key the server revoked is
    /// replaced by a new one, certified again.
    async fn register_with(&mut self, secrets: &AccountSecrets) -> Result<(), ClientError> {
        for _ in 0..2 {
            self.adopt(secrets)?;
            if self.register_device().await? {
                self.set_status(IdentityStatus::Ready);
                return Ok(());
            }
        }
        Err(ClientError::IdentityNotReady(IdentityStatus::NeedsRecovery))
    }

    /// Checks a chat password the user chooses.
    fn choose_password(&self, password: &str) -> Result<ChatPassword, ClientError> {
        if self.login.as_ref().is_some_and(|login| login.is(password)) {
            return Err(ClientError::SamePassword);
        }
        let known: Vec<&str> = self.known.iter().map(String::as_str).collect();
        Ok(ChatPassword::choose(password, &known)?)
    }

    /// The sealed account secret the server keeps, `None` if there is none.
    async fn sealed_secret(&mut self) -> Result<Option<Vec<u8>>, ClientError> {
        let reply = self
            .request(Out::GetSealedSecret(pb::GetSealedSecret {}))
            .await?;
        match reply {
            In::SealedSecret(reply) => {
                Ok((!reply.sealed_secret.is_empty()).then_some(reply.sealed_secret))
            }
            // A server from before the chat password does not know the request.
            In::Error(error) if error.code() == pb::ErrorCode::BadRequest => {
                Err(ClientError::NoPasswordSupport)
            }
            In::Error(error) => Err(server_error(error)),
            _ => Err(ClientError::Unexpected("expected SealedSecret")),
        }
    }

    pub(crate) async fn password_status(&mut self) -> Result<PasswordStatus, ClientError> {
        match self.sealed_secret().await {
            Ok(Some(_)) => Ok(PasswordStatus::Set),
            Ok(None) => Ok(PasswordStatus::PhraseOnly),
            Err(ClientError::NoPasswordSupport) => Ok(PasswordStatus::Unsupported),
            Err(error) => Err(error),
        }
    }

    async fn put_sealed_secret(
        &mut self,
        public_key: [u8; 32],
        sealed_secret: Vec<u8>,
    ) -> Result<(), ClientError> {
        expect_ok(
            self.request(Out::PutSealedSecret(pb::PutSealedSecret {
                public_key: public_key.to_vec(),
                sealed_secret,
            }))
            .await?,
        )
    }

    pub(crate) async fn create_identity(&mut self, password: &str) -> Result<(), ClientError> {
        match self.status() {
            IdentityStatus::NeedsSetup => {}
            status => return Err(ClientError::IdentityNotReady(status)),
        }
        let password = self.choose_password(password)?;
        // An older server would drop the sealed secret without a word, and the history with
        // it: ask first.
        self.sealed_secret().await?;
        let (secrets, sealed_secret) = new_secret(password, self.user_id()?).await?;
        expect_ok(
            self.request(Out::RegisterIdentity(pb::RegisterIdentity {
                public_key: secrets.identity.public_key().to_vec(),
                sealed_secret,
            }))
            .await?,
        )?;
        self.register_with(&secrets).await?;
        self.start().await
    }

    /// The account secret behind the chat password.
    async fn open_secret(&mut self, password: &str) -> Result<AccountSecret, ClientError> {
        let sealed = self
            .sealed_secret()
            .await?
            .ok_or(ClientError::NoChatPassword)?;
        let user_id = self.user_id()?;
        let password = ChatPassword::typed(password);
        match slow(move || AccountSecret::open(&sealed, &password, user_id)).await {
            Err(ClientError::E2e(E2eError::Decrypt)) => Err(ClientError::WrongChatPassword),
            other => other,
        }
    }

    pub(crate) async fn unlock_identity(&mut self, password: &str) -> Result<(), ClientError> {
        match self.status() {
            IdentityStatus::NeedsRecovery => {}
            status => return Err(ClientError::IdentityNotReady(status)),
        }
        let secret = self.open_secret(password).await?;
        let secrets = slow(move || secret.derive()).await?;
        let user_id = self.user_id()?;
        // The secret must give the identity others know, not one sealed before a reset.
        if self.server_identity(user_id).await? != Some(secrets.identity.public_key()) {
            return Err(ClientError::WrongSealedSecret);
        }
        self.register_with(&secrets).await?;
        self.start().await
    }

    /// With the phrase: unlocks this device if it needs it, and sets the chat password if one
    /// is given.
    pub(crate) async fn recover_identity(
        &mut self,
        phrase: &RecoveryPhrase,
        password: Option<&str>,
    ) -> Result<(), ClientError> {
        let locked = match self.status() {
            IdentityStatus::NeedsRecovery => true,
            IdentityStatus::Ready => false,
            status => return Err(ClientError::IdentityNotReady(status)),
        };
        let password = password.map(|p| self.choose_password(p)).transpose()?;
        let user_id = self.user_id()?;
        let secret = phrase.secret();
        let secrets = slow(move || secret.derive()).await?;
        let public_key = secrets.identity.public_key();
        if self.server_identity(user_id).await? != Some(public_key) {
            return Err(ClientError::WrongPhrase);
        }
        if let Some(password) = password {
            self.sealed_secret().await?;
            let secret = secrets.secret.clone();
            let sealed = slow(move || secret.seal(&password, user_id)).await?;
            self.put_sealed_secret(public_key, sealed).await?;
        }
        if locked {
            self.register_with(&secrets).await?;
            self.start().await?;
        } else {
            self.keep_secret(&secrets)?;
        }
        Ok(())
    }

    /// On a device set up by 0.3.0-rc.1, once its user proved to have the secret.
    fn keep_secret(&mut self, secrets: &AccountSecrets) -> Result<(), ClientError> {
        if let Some(own) = &mut self.own
            && own.public_key == secrets.identity.public_key()
        {
            own.secret = Some(secrets.secret.clone());
            self.save_own()?;
        }
        Ok(())
    }

    /// Without `current`, this device must keep the account secret.
    pub(crate) async fn change_password(
        &mut self,
        current: Option<&str>,
        new: &str,
    ) -> Result<(), ClientError> {
        self.require_ready()?;
        let new = self.choose_password(new)?;
        let user_id = self.user_id()?;
        let kept = self.own.as_ref().and_then(|own| own.secret.clone());
        let secret = match (kept, current) {
            (Some(secret), _) => {
                self.sealed_secret().await?;
                secret
            }
            (None, Some(current)) => self.open_secret(current).await?,
            (None, None) => return Err(ClientError::CurrentPasswordNeeded),
        };
        let (secrets, sealed) = slow(move || {
            let sealed = secret.seal(&new, user_id)?;
            Ok((secret.derive()?, sealed))
        })
        .await?;
        // The server refuses it if the identity changed meanwhile.
        self.put_sealed_secret(secrets.identity.public_key(), sealed)
            .await?;
        self.keep_secret(&secrets)
    }

    pub(crate) async fn reset_identity(&mut self, password: &str) -> Result<(), ClientError> {
        match self.status() {
            IdentityStatus::Ready | IdentityStatus::NeedsRecovery => {}
            status => return Err(ClientError::IdentityNotReady(status)),
        }
        let password = self.choose_password(password)?;
        self.sealed_secret().await?;
        let (secrets, sealed_secret) = new_secret(password, self.user_id()?).await?;
        expect_ok(
            self.request(Out::ResetIdentity(pb::ResetIdentity {
                public_key: secrets.identity.public_key().to_vec(),
                sealed_secret,
            }))
            .await?,
        )?;
        // The device keeps its key and rejoins each group by external commit, in place of
        // its former leaf.
        self.device.forget_groups()?;
        self.register_with(&secrets).await?;
        self.groups_dirty = true;
        self.start().await
    }

    /// An `IdentityChange` event.
    pub(crate) async fn apply_identity_change(
        &mut self,
        change: &pb::IdentityChange,
    ) -> Result<(), ClientError> {
        let Ok(key) = key32(&change.public_key) else {
            return Ok(());
        };
        let user_id = change.user_id;
        if user_id == self.user_id()? {
            if self.own.as_ref().is_some_and(|own| own.public_key == key) {
                return Ok(());
            }
            self.forget_own()?;
            self.set_status(IdentityStatus::NeedsRecovery);
            self.emit(ClientEvent::IdentityChanged { user_id }).await;
            self.emit(ClientEvent::IdentityNeeded(IdentityStatus::NeedsRecovery))
                .await;
            return Ok(());
        }
        match self.book.get(&user_id) {
            None => {
                self.book.insert(user_id, key);
            }
            Some(pinned) if *pinned == key => {
                self.pending.remove(&user_id);
                self.device.accept_identity_change(user_id)?;
            }
            Some(_) => {
                self.pending.insert(user_id, key);
                self.device.identity_changed(user_id)?;
                self.emit(ClientEvent::IdentityChanged { user_id }).await;
            }
        }
        self.save_keys()
    }

    pub(crate) fn accept_identity_change(&mut self, user_id: u64) -> Result<(), ClientError> {
        if let Some(key) = self.pending.remove(&user_id) {
            self.book.insert(user_id, key);
            self.save_keys()?;
        }
        self.device.accept_identity_change(user_id)?;
        Ok(())
    }
}
