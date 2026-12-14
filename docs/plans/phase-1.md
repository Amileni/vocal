# Plan de la phase 1 : prototype vocal

**Objectif :** deux amis se parlent via le serveur avec `vocal-cli`, et N1 et N2 sont mesurées.

**Architecture :** serveur QUIC qui relaie des datagrammes Opus sans les décoder ; bibliothèque
cliente sans interface ; client en ligne de commande avec audio par fichiers puis WASAPI.

**Specs :** `docs/spec/`, `proto/vocal.proto`. Les lire avec ce plan.

## Contraintes globales

- 48 kHz ; charge Opus de 1 à 1000 octets ; trames de contrôle de 1 Mio au plus.
- Crates et versions : `docs/spec/02-architecture.md`.
- Chaque tâche : tests écrits d'abord, puis `fmt`, `clippy -D warnings` et `test` au vert.
- Dépôt public : aucune donnée réelle ni secret.

## Points à surveiller

1. Horloges des deux PC légèrement différentes : le retard ne doit pas grossir (test en T1.6).
2. Gros transfert pendant une conversation : le contrôle de congestion QUIC peut retarder la
   voix (mesure en T1.10).
3. Périphérique débranché ou changé en cours d'appel : réouverture sans plantage (T1.9).
4. Coupure réseau de 30 s : reconnexion et retour dans le même salon (test en T1.7).
5. Périphérique en 44,1 kHz ou micro mono avec profil stéréo (test en T1.9).

## T1.0 Création du dépôt

**Dépend de :** rien.

- [ ] Demander au propriétaire le nom du dépôt (par défaut `vocal`).
- [ ] Vérifier qu'aucun fichier ne contient de secret ni de donnée personnelle.
- [ ] Créer le dépôt GitHub public et pousser ces fichiers sur `main`, avec un fichier
      `LICENSE` contenant le texte officiel de l'AGPL-3.0 (`gh api licenses/agpl-3.0 --jq .body`).
      C'est le seul push direct sur `main`.
- [ ] Remettre au propriétaire la liste des réglages de `07-tests-ci.md`. La protection des
      jobs `check` et `deny` s'active après T1.1.

## T1.1 Workspace et CI

**Dépend de :** T1.0.
**Fichiers :** `Cargo.toml`, `rust-toolchain.toml`, `clippy.toml`, `deny.toml`, `.gitignore`,
`crates/{protocol,audio,client-core,server,cli}/`, `.github/workflows/ci.yml`,
`.github/dependabot.yml`, `.github/pull_request_template.md`.
**Produit :** `vocal_protocol::{PROTOCOL_VERSION: u32 = 1, ALPN: &[u8] = b"vocal/1", pb}` ;
`pb` est généré par `build.rs` avec `protox` puis `prost-build` depuis `proto/vocal.proto`.

- [ ] `[workspace.package]` : `license = "AGPL-3.0-only"` et `repository` (URL du dépôt), hérités
      par chaque crate.
- [ ] Test `client_message_round_trips` : un `Hello` encodé puis décodé est identique.
- [ ] Workflows et outillage conformes à `07-tests-ci.md`.
- [ ] CI verte sur Linux et Windows.

## T1.2 Trames et en-tête vocal

**Dépend de :** T1.1. **Fichiers :** `crates/protocol/src/{frame,voice,error}.rs`.

```rust
pub const MAX_FRAME_LEN: usize = 1 << 20;
pub const MAX_VOICE_PAYLOAD: usize = 1000;
pub fn encode_frame<M: prost::Message>(msg: &M, out: &mut Vec<u8>) -> Result<(), ProtocolError>;
impl FrameDecoder {
    pub fn push(&mut self, bytes: &[u8]);
    pub fn next<M: prost::Message + Default>(&mut self) -> Result<Option<M>, ProtocolError>;
}
pub struct VoiceHeader { pub flags: u8, pub seq: u16, pub timestamp: u32 }
pub fn encode_client_voice(h: VoiceHeader, payload: &[u8], out: &mut Vec<u8>) -> Result<(), ProtocolError>;
pub fn decode_client_voice(datagram: &[u8]) -> Result<(VoiceHeader, &[u8]), ProtocolError>;
pub fn encode_server_voice(h: VoiceHeader, speaker: u32, payload: &[u8], out: &mut Vec<u8>) -> Result<(), ProtocolError>;
pub fn decode_server_voice(datagram: &[u8]) -> Result<(VoiceHeader, u32, &[u8]), ProtocolError>;
pub enum ProtocolError { FrameTooLarge, Decode, Truncated, BadVersion, EmptyPayload, PayloadTooLarge }
```

- [ ] `frame_decoder_handles_split_input` : octet par octet, un seul message sort, à la fin.
- [ ] `frame_decoder_rejects_oversize_length` : préfixe `0x00100001` → `FrameTooLarge` avant le corps.
- [ ] `client_voice_layout` : drapeaux 1, seq `0x0102`, horodatage `0x03040506`, charge `[0xAA]`
      → `[1,1,1,2,3,4,5,6,0xAA]`.
- [ ] `server_voice_layout` : émetteur 7 → octets 8..12 = `[0,0,0,7]`.
- [ ] `voice_rejects_invalid` : 0 octet, 1001 octets, version 2, datagramme de 7 octets → les
      quatre erreurs correspondantes.

## T1.3 Serveur : connexion et authentification de développement

**Dépend de :** T1.2. **Fichiers :** `crates/server/src/{lib,main,config,tls,net,session}.rs`,
`crates/server/tests/auth.rs`.

```rust
impl Config { pub fn load(path: &Path) -> anyhow::Result<Config>; }
pub struct ServerOptions { pub auth_timeout: Duration }          // 10 s ; réduit dans les tests
pub async fn start(config: Config, options: ServerOptions) -> anyhow::Result<ServerHandle>;
impl ServerHandle {
    pub fn local_addr(&self) -> SocketAddr;
    pub fn cert_fingerprint(&self) -> [u8; 32];
    pub async fn shutdown(self);
}
```

- [ ] `unknown_config_key_is_rejected`.
- [ ] `relative_paths_resolve_from_config_dir`.
- [ ] `self_signed_cert_is_reused` : même empreinte après redémarrage.
- [ ] `dev_auth_succeeds` : `HelloOk`, `AuthOk` puis `ServerState` avec 5 salons.
- [ ] `wrong_or_empty_dev_key_is_rejected` : `AUTH_FAILED`, connexion fermée.
- [ ] `wrong_protocol_version` → `UNSUPPORTED_VERSION` ; message avant `Hello` → fermeture.
- [ ] `silent_connection_is_closed` après `auth_timeout` ; la 21e connexion non authentifiée
      est refusée.

## T1.4 Serveur : salons et relais vocal

**Dépend de :** T1.3. **Fichiers :** `crates/server/src/{router,relay,rate}.rs`,
`crates/server/tests/relay.rs`.

```rust
impl Router {
    pub fn join(&mut self, session: u32, channel: u64);
    pub fn leave(&mut self, session: u32);
    pub fn recipients(&self, sender: u32) -> Arc<[u32]>;   // sans l'émetteur ni les « casque coupé »
}
impl RateWindow { pub fn allow(&mut self, now: Instant) -> bool; }   // 250 par seconde glissante
```

- [ ] `rate_window_drops_251st_packet`.
- [ ] `relays_only_within_channel` : A et B salon 1, C salon 2 ; seul B reçoit A.
- [ ] `speaker_id_comes_from_connection`.
- [ ] `deafened_member_receives_nothing` ; émetteur `muted` non relayé.
- [ ] `invalid_datagram_is_dropped_connection_kept`.
- [ ] `disconnect_notifies_others` : `VoiceState` avec `connected = false`.
- [ ] Le serveur journalise toutes les 60 s les p50 et p99 du temps de relais (lecture du
      datagramme → envoi aux destinataires).

Exécution sans Docker (même tâche que ci-dessus) :

- [ ] `config.example.toml` et `contrib/vocal-server.service`.
- [ ] Test `binary_starts_from_example_config` : le binaire démarre hors conteneur et s'arrête
      proprement.

## T1.5 Codec Opus

**Dépend de :** T1.1. **Fichiers :** `crates/audio/src/{profile,codec,error}.rs`.

```rust
pub fn frame_samples(profile: AudioProfile) -> usize;          // par canal
pub fn channels(profile: AudioProfile) -> u16;
impl Encoder {
    pub fn new(profile: AudioProfile) -> Result<Self, AudioError>;
    pub fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), AudioError>;
}
impl Decoder {
    pub fn new(channels: u16) -> Result<Self, AudioError>;
    pub fn decode(&mut self, packet: Option<&[u8]>, fec: bool, out: &mut [f32]) -> Result<usize, AudioError>;
}
```

- [ ] `profile_table_matches_spec` : 480, 240, 960, 960, 960 échantillons ; canaux et réglages de
      `04-audio.md`.
- [ ] `sine_survives_round_trip` : 440 Hz pendant 1 s, niveau RMS à ±3 dB après les 50 premières ms.
- [ ] `payload_never_exceeds_1000_bytes` : bruit blanc, tous les profils.
- [ ] `wrong_frame_length_is_an_error`.

## T1.6 Tampon de gigue

**Dépend de :** T1.5. **Fichiers :** `crates/audio/src/jitter.rs`.

```rust
pub struct VoicePacket { pub seq: u16, pub timestamp: u32, pub end_of_talk: bool, pub payload: Vec<u8> }
pub enum Playout { Packet(Vec<u8>), Fec(Vec<u8>), Conceal, Silence }
impl JitterBuffer {
    pub fn new(frame_samples: u32) -> Self;
    pub fn push(&mut self, packet: VoicePacket, arrival: Duration);
    pub fn pop(&mut self) -> Playout;                          // appelé une fois par trame
    pub fn target_ms(&self) -> u32;
}
```

- [ ] `reorders_packets` (0, 2, 1) ; `ignores_duplicates_and_late_packets`.
- [ ] `gap_uses_next_packet_fec` ; sans paquet suivant : `Conceal` 100 ms au plus, puis `Silence`.
- [ ] `end_of_talk_gives_silence` ; `seq_and_timestamp_wrap`.
- [ ] `target_grows_with_jitter` : ±40 ms simulés, cible en hausse, jamais au-delà de 120 ms.
- [ ] `clock_drift_does_not_accumulate` : émetteur 0,1 % plus rapide puis plus lent pendant
      10 min simulées, retard ≤ cible + 2 trames.

## T1.7 Bibliothèque cliente

**Dépend de :** T1.4. **Fichiers :** `crates/client-core/src/{connection,trust,events}.rs`,
`crates/client-core/tests/session.rs`.

```rust
pub enum ServerTrust { WebPki { server_name: String }, Fingerprint([u8; 32]) }
pub struct ConnectOptions { pub server: String, pub trust: ServerTrust, pub dev_key: String, pub display_name: String }
impl Client {
    pub async fn connect(options: ConnectOptions) -> Result<(Client, mpsc::Receiver<ClientEvent>), ClientError>;
    pub async fn join(&self, channel_id: u64) -> Result<(), ClientError>;
    pub async fn leave(&self) -> Result<(), ClientError>;
    pub fn send_voice(&self, header: VoiceHeader, payload: &[u8]) -> Result<(), ClientError>;
    pub async fn close(self);
}
pub enum ClientEvent {
    State(pb::ServerState), Member(pb::VoiceState),
    Voice { speaker: u32, header: VoiceHeader, payload: Bytes },
    Reconnecting, Reconnected, Disconnected(ClientError),
}
```

- [ ] `fingerprint_mismatch_fails`.
- [ ] `reconnects_and_rejoins` après redémarrage du serveur de test.
- [ ] `auth_failure_is_not_retried`.

## T1.8 Pipeline voix et `vocal-cli` avec fichiers

**Dépend de :** T1.6, T1.7. **Fichiers :** `crates/audio/src/{backend,file}.rs`,
`crates/client-core/src/{pipeline,sim}.rs`, `crates/cli/src/main.rs`.
**Produit :** traits `CaptureBackend` et `PlaybackBackend` (voir `04-audio.md`) ; `LossSim {
seed, loss, reorder, jitter_ms }` appliqué à la réception, pour les tests.

Commande : `vocal-cli --server HÔTE:PORT --name NOM --dev-key CLÉ [--fingerprint HEX]
join <salon> [--input in.wav] [--output out.wav]`.

- [ ] `two_clients_exchange_a_tone` : 440 Hz envoyé par A, présent sur ≥ 80 % de la durée chez B.
- [ ] `three_speakers_are_mixed` sans dépasser [-1, 1].
- [ ] `ten_percent_loss` : ≥ 90 % de la durée non silencieuse.

## T1.9 Audio Windows

**Dépend de :** T1.8. **Fichiers :** `crates/audio/src/{wasapi,cpal_backend,resample,device}.rs`.
**Produit :** options `--list-devices`, `--backend wasapi|cpal`, `--exclusive`, `--input-device`,
`--output-device`.

- [ ] Test `resample_44100_to_48000` (fréquence conservée) et `mono_mic_to_stereo_profile`.
- [ ] Repli sur `cpal` si WASAPI échoue, raison journalisée.
- [ ] Inscrire dans `docs/tests-manuels.md` : M-01 conversation à deux PC ; M-02 débranchement
      du casque ; M-03 latence bouche-à-oreille ; M-04 30 minutes sans dérive audible.

## T1.10 Image, release et mesures

**Dépend de :** T1.8. **Fichiers :** `docker/`, `.github/workflows/release.yml`,
`crates/cli/src/bench.rs`, `docs/rapport-phase-1.md`.

`vocal-cli bench --clients 10 --speakers 3 --seconds 60 [--bulk-mib 25]` affiche les paquets
envoyés, reçus, perdus et les p50/p99 aller du relais vus des clients ; `--bulk-mib` utilise le
puits `0x7F`.

- [ ] Test `bench_runs_locally` (2 s) sans perte.
- [ ] `docker/smoke.sh` écrit d'abord ; image, compose et `release.yml` conformes à `07` et `08`.
- [ ] `docs/installation.md` : installation avec et sans Docker.
- [ ] Rapport : N1 (p99 serveur), pertes et p99 avec et sans transfert, sur machine nommée
      de façon générique. N2 reste « à mesurer » tant que le propriétaire n'a pas fait M-03.

**Fin de phase :** le propriétaire lit le rapport. Si la voix se dégrade pendant un transfert,
proposer (sans l'appliquer) une seconde connexion dédiée ou un transport UDP chiffré.
