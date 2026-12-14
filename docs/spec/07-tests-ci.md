# Tests et CI

## Niveaux de test

| Niveau | Contenu | Où |
| --- | --- | --- |
| Unitaire | protocole, gigue, permissions, codec | CI, Linux et Windows |
| Intégration | serveur réel sur `127.0.0.1`, plusieurs clients, audio par fichiers | CI |
| Robustesse | pertes, réordonnancement, gigue et dérive d'horloge simulés (graine fixe) | CI |
| Performance | relais avec 10 clients dont 3 parlent, puis 100 flux | manuel, résultat noté |
| Matériel | micro, casque, latence bouche-à-oreille | manuel, `docs/tests-manuels.md` |

Les tests ne dépendent ni d'Internet ni d'un périphérique audio. Pas d'attente fixe (`sleep`)
pour synchroniser : attendre un événement avec un délai maximal.

## Latence bouche-à-oreille

Un clic joué près du micro du poste A ; enregistrer sur un même appareil le clic direct et sa
sortie au casque du poste B ; mesurer l'écart sur 10 essais ; noter la médiane, le matériel,
le profil et le mode audio.

## Outillage du workspace (créé par la tâche T1.1)

- `rust-toolchain.toml` : dernière version stable au moment de T1.1 (1.97 au minimum), avec
  `rustfmt` et `clippy`. `Cargo.lock` est versionné, `resolver = "3"`, édition 2024.
- Lints du workspace : `unsafe_code = "deny"`, `clippy::unwrap_used` et `expect_used` en
  avertissement, autorisés dans les tests (`clippy.toml`).
- `deny.toml` : cibles Linux et Windows ; licences MIT, Apache-2.0 (avec ou sans exception
  LLVM), BSD-2-Clause, BSD-3-Clause, ISC, Unicode-3.0, Zlib, CC0-1.0 ; crates retirées
  refusées ; sources hors crates.io refusées.
- `.gitignore` : `target/`, `data/`, `.env*`, `*.pem`, `*.key`, `*.crt`, `*.db*`, `config.toml`.

## GitHub Actions

Règles communes : runners `ubuntu-latest` et `windows-latest` hébergés par GitHub ;
`permissions: contents: read` au niveau du workflow, élargies job par job ; `timeout-minutes: 30` ;
Rust installé par `rustup toolchain install` (lit `rust-toolchain.toml`).

Versions vérifiées le 14 décembre 2026, à épingler telles quelles (Dependabot les mettra à jour) :

| Action | Version | SHA |
| --- | --- | --- |
| `actions/checkout` | v7.0.1 | `3d3c42e5aac5ba805825da76410c181273ba90b1` |
| `actions/upload-artifact` | v7.0.2 | `cf430e030ddbb5b0abf93d22962f4752f3646cd9` |
| `actions/download-artifact` | v8.0.2 | `9000827ccba6bdab643e8b6fd33ac0654aef8333` |
| `actions/setup-node` (phase 5) | v7.2.0 | `8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce` |
| `Swatinem/rust-cache` | v2.9.3 | `d1527c8f67ef9af357290475d4af4b0fab8f12e0` |
| `EmbarkStudios/cargo-deny-action` | v2.1.5 | `bb119f768ea239e765aeaef5769558d4f21213aa` |
| `docker/setup-buildx-action` | v4.4.1 | `f87e5991a6d7451dcb8d9637bfbc97413f497069` |
| `docker/login-action` | v4.8.0 | `8aa5831fb8d48d8f76594c7ddde61ae58019f550` |
| `docker/metadata-action` | v6.2.0 | `dc802804100637a589fabce1cb79ff13a1411302` |
| `docker/build-push-action` | v7.4.0 | `c3c9e263c25d99ce0380d002d59b67737d91b0dc` |

### `ci.yml`

Déclencheurs : `pull_request`, `push` sur `main`. `concurrency` par référence avec annulation.

| Job | Contenu | Lancé si |
| --- | --- | --- |
| `changes` | liste les parties modifiées avec `git diff --name-only` | toujours |
| `check` (matrice Linux et Windows, `fail-fast: false`) | `cargo fmt --all --check` (Linux), `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` | code Rust, `proto/` |
| `deny` | `cargo-deny-action` | `Cargo.*`, `deny.toml` |
| `image` (à partir de T1.10) | construit l'image sans la publier, puis `docker/smoke.sh` | serveur, `docker/` |
| `web` (phase 5) | `npm ci`, lint, typage, tests, build | `web/`, `proto/` |

Un changement sous `.github/` relance tout. Le filtrage se fait par `if:` sur les jobs, pas par
`paths:` sur le workflow : un job sauté ne bloque pas la PR.

Clippy tourne aussi sous Windows, sinon le code `cfg(windows)` n'est jamais analysé. À partir de
T1.8, le job Windows publie `vocal-cli.exe` en artefact (7 jours) pour les tests manuels.

### `release.yml` (T1.10)

Déclencheur : tag `v*`, posé par le propriétaire. Une seule version pour tout le dépôt.

1. `server` : binaire Linux statique (`x86_64-unknown-linux-musl`), artefact.
2. `windows` : `cargo build --release --locked -p vocal-cli`, artefact.
3. `image` (`packages: write`) : image publiée sur `ghcr.io/<propriétaire>/<dépôt>` avec
   `GITHUB_TOKEN`.
4. `publish` (`contents: write`, après 1 à 3) : fichiers et `SHA256SUMS`, puis
   `gh release create` avec notes générées ; les versions `v0.*` sont des préversions.

En phase 2 : installeur Tauri (NSIS, sans droits administrateur) et signature des mises à jour
avec les secrets `TAURI_SIGNING_PRIVATE_KEY` et `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, fournis
par le propriétaire.

### `dependabot.yml` et modèle de PR

Mises à jour hebdomadaires groupées pour `cargo` et `github-actions` (`npm` en phase 2). Le modèle
de PR demande : identifiant de tâche, résumé, critères cochés, tests manuels restants, nouvelles
dépendances.

## Réglages du dépôt (faits par le propriétaire, pas par l'agent)

- Protéger `main` : PR obligatoire, jobs `check` et `deny` requis.
- Jeton des workflows en lecture seule par défaut.
- Approbation requise pour les workflows venant d'un fork.
- Activer la détection de secrets avec blocage au push.
