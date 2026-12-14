# vocal (nom provisoire)

Chat vocal auto-hébergé, faible latence, avec chat texte et images. Serveur Rust, client Windows.

État : phase 1 en cours ; workspace Rust et CI en place (T1.1).

Vérifications locales (Rust installé avec `rustup`, version lue dans `rust-toolchain.toml`) :

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

- Instructions pour l'agent de code : [`AGENTS.md`](AGENTS.md)
- Spécifications : [`docs/spec/`](docs/spec/)
- Plan : [`docs/plans/phase-1.md`](docs/plans/phase-1.md), puis
  [`feuille-de-route.md`](docs/plans/feuille-de-route.md)

Premier message à donner à l'agent :

> Lis AGENTS.md, puis réalise la tâche T1.0 de docs/plans/phase-1.md (création du dépôt),
> puis T1.1 dans une pull request.

Le serveur se lance en binaire autonome ou dans Docker.

## Licence

[AGPL-3.0](LICENSE)
