//! The account's identity on this device (`06-security.md`): created on the first device,
//! recovered with the phrase on the others, reset when the phrase is lost; and the identity
//! changes of other accounts.

use tracing::{info, warn};
use vocal_e2e::{AccountSecrets, RecoveryPhrase};
use vocal_protocol::pb::{self, client_message::Body as Out, server_message::Body as In};

use crate::chat::{ChatState, IdentityStatus, Own, key32};
use crate::connection::{expect_ok, server_error};
use crate::{ClientError, ClientEvent};

/// The phrase's key derivation is slow on purpose: off the async threads.
async fn derive(phrase: RecoveryPhrase) -> Result<(RecoveryPhrase, AccountSecrets), ClientError> {
    tokio::task::spawn_blocking(move || {
        let secrets = phrase.derive()?;
        Ok((phrase, secrets))
    })
    .await
    .map_err(|_| ClientError::Unexpected("key derivation stopped"))?
}

async fn new_phrase() -> Result<(RecoveryPhrase, AccountSecrets), ClientError> {
    derive(RecoveryPhrase::generate()?).await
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
                info!("the account's identity changed: this device needs the new phrase");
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
    /// device, which now needs the phrase again.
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

    /// Keeps the secrets the phrase gave and certifies this device with them.
    fn adopt(&mut self, secrets: &AccountSecrets) -> Result<(), ClientError> {
        let user_id = self.user_id()?;
        let public_key = secrets.identity.public_key();
        let certificate = secrets.identity.certify(&self.device.public_key(), user_id);
        self.device.set_certificate(certificate)?;
        self.own = Some(Own {
            user_id,
            public_key,
            backup_key: secrets.backup_key.clone(),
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

    pub(crate) async fn create_identity(&mut self) -> Result<RecoveryPhrase, ClientError> {
        match self.status() {
            IdentityStatus::NeedsSetup => {}
            status => return Err(ClientError::IdentityNotReady(status)),
        }
        let (phrase, secrets) = new_phrase().await?;
        expect_ok(
            self.request(Out::RegisterIdentity(pb::RegisterIdentity {
                public_key: secrets.identity.public_key().to_vec(),
            }))
            .await?,
        )?;
        self.register_with(&secrets).await?;
        self.start().await?;
        Ok(phrase)
    }

    pub(crate) async fn recover_identity(
        &mut self,
        phrase: &RecoveryPhrase,
    ) -> Result<(), ClientError> {
        match self.status() {
            IdentityStatus::NeedsRecovery => {}
            status => return Err(ClientError::IdentityNotReady(status)),
        }
        let phrase = RecoveryPhrase::parse(phrase.words())?;
        let (_, secrets) = derive(phrase).await?;
        let user_id = self.user_id()?;
        if self.server_identity(user_id).await? != Some(secrets.identity.public_key()) {
            return Err(ClientError::WrongPhrase);
        }
        self.register_with(&secrets).await?;
        self.start().await
    }

    pub(crate) async fn reset_identity(&mut self) -> Result<RecoveryPhrase, ClientError> {
        match self.status() {
            IdentityStatus::Ready | IdentityStatus::NeedsRecovery => {}
            status => return Err(ClientError::IdentityNotReady(status)),
        }
        let (phrase, secrets) = new_phrase().await?;
        expect_ok(
            self.request(Out::ResetIdentity(pb::ResetIdentity {
                public_key: secrets.identity.public_key().to_vec(),
            }))
            .await?,
        )?;
        // The device keeps its key and rejoins each group by external commit, in place of
        // its former leaf.
        self.device.forget_groups()?;
        self.register_with(&secrets).await?;
        self.groups_dirty = true;
        self.start().await?;
        Ok(phrase)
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
