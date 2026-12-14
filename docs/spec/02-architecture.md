# Architecture

## Dépôt

```
proto/vocal.proto        contrat du protocole de contrôle
crates/protocol          types générés, trames, en-tête vocal (sans E/S)
crates/audio             codec, tampon de gigue, backends de capture et lecture
crates/client-core       connexion QUIC, session, pipeline voix (sans interface)
crates/cli               client en ligne de commande (vocal-cli), prototype et tests
crates/server            binaire vocal-server
apps/desktop             application Tauri 2 (phase 2)
web/                     chat Android (phase 5), servi par le serveur depuis web_dir
docker/                  Dockerfile, compose, test de démarrage
contrib/                 service systemd
config.example.toml
```

Sens des dépendances : `protocol` ← `audio` ← `client-core` ← (`cli`, `apps/desktop`).
`server` ne dépend que de `protocol`.

## Bibliothèques imposées

| Usage | Crate | Version majeure |
| --- | --- | --- |
| Asynchrone | `tokio` | 1 |
| QUIC | `quinn` avec `rustls` | 0.11 / 0.23 |
| Protobuf | `prost`, `prost-build`, `protox` (sans `protoc`) | 0.14 / 0.10 |
| Certificat auto-signé | `rcgen` | 0.14 |
| Opus | `opusic-c` (libopus compilée, demande CMake) | 1.6 |
| Audio Windows | `wasapi`, repli `cpal` (cibles `cfg(windows)` uniquement) | 0.28 / 0.18 |
| File audio sans verrou | `rtrb` | 0.4 |
| Base de données | `rusqlite` (fonction `bundled`) | 0.44 |
| Mots de passe | `argon2` | 0.6 |
| HTTP (phase 2) | `axum` | 0.8 |
| Suppression de bruit (phase 2) | `nnnoiseless` | 0.5 |
| Interface (phase 2) | `tauri` 2 (pas la 3 alpha), interface React + TypeScript | 2 |
| Journaux | `tracing` | 0.1 |

Changer une bibliothèque imposée demande une entrée dans `docs/decisions.md` et l'accord du
propriétaire.

## Serveur

- Une tâche tokio par connexion. L'état partagé (sessions, salons) est derrière un verrou
  court, jamais tenu pendant une E/S. Le relais vocal lit une copie immuable de la liste des
  destinataires.
- SQLite en mode WAL, accédée par un fil dédié recevant des commandes par canal.
- Arrêt propre sur SIGTERM.

## Exécution sans Docker

- `vocal-server --config <chemin>` ; `config.toml` du dossier courant par défaut.
- Les chemins relatifs (`data_dir`, certificats, `web_dir`) partent du dossier du fichier de
  configuration. Aucun chemin `/data` codé en dur.
- Linux x86_64 est pris en charge ; Windows sert seulement au développement et aux tests.

## Configuration du serveur (exemple utilisé dans Docker)

```toml
data_dir = "/data"
quic_listen = "0.0.0.0:4433"
http_listen = "0.0.0.0:8080"        # phase 2 ; port non redirigé sur la box
public_url = "https://vocal.example.org"
tls_cert = ""                        # vide : certificat auto-signé créé dans data_dir
tls_key = ""
dev_key = ""                         # phase 1 uniquement, supprimé en phase 2
download_url = ""                    # phase 2 : page des releases
max_upload_mib = 25                  # phase 3
storage_quota_gib = 10               # phase 3
web_dir = ""                         # phase 5 : fichiers de la PWA
```

Une clé inconnue fait échouer le démarrage.
