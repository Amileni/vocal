# Instructions pour l'agent de code

Ce dépôt construit un chat vocal auto-hébergé en Rust : serveur Linux, application Windows,
puis chat sur Android. Nom de travail : `vocal`. Tout est dans ce seul dépôt. Le serveur tourne en
binaire autonome sur Linux **et** dans Docker.

## À lire avant de coder

1. `docs/spec/01-produit.md` : quoi construire, et quoi ne pas construire.
2. `docs/spec/02-architecture.md` : crates, dépendances autorisées, interfaces.
3. La spec du domaine touché : `03-protocole`, `04-audio`, `05-donnees-permissions`,
   `06-securite`, `07-tests-ci`.
4. `docs/plans/` : la tâche à exécuter.

En cas de conflit : `proto/vocal.proto` et `docs/spec/` priment sur les plans.

## Méthode

- Une tâche = une branche `task/<id>-<sujet>` = une pull request.
- Test d'abord : écrire le test, le voir échouer, implémenter, le voir passer.
- Ne pas commencer une tâche dont les dépendances ne sont pas fusionnées.
- Avant chaque phase à partir de la 2, écrire `docs/plans/phase-N.md` au même format que la
  phase 1, l'ouvrir en PR et attendre la validation du propriétaire.
- Ambiguïté : choisir l'option la plus simple, la noter dans `docs/decisions.md`
  (date, question, choix, raison) et le signaler dans la PR.

## Avant toute pull request

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Terminé = ces trois commandes passent, la CI est verte sur Linux et Windows, les critères de la
tâche sont cochés, la doc est à jour.

## Règles de code

- `unsafe` interdit, sauf dans le module WASAPI, avec un commentaire `// SAFETY:` par bloc.
- Pas de `unwrap`/`expect` hors tests et initialisation de `main`.
- Erreurs : `thiserror` dans les bibliothèques, `anyhow` dans les binaires.
- Aucune allocation, aucun verrou bloquant ni journalisation dans les callbacks audio.
- Code, commentaires, commits en anglais. Textes d'interface et documentation en français.
- Commits au format Conventional Commits (`feat:`, `fix:`, `test:`, `docs:`, `ci:`).
- Toute nouvelle dépendance est justifiée dans la PR et passe `cargo deny check`.
- Ne pas copier de code d'un autre projet (Mumble, Mumcord, etc.).

## Licence

AGPL-3.0-only. Toute dépendance doit être compatible (liste dans `07-tests-ci.md`).

## Dépôt public : interdits

- Aucun secret, jeton, clé, certificat ou fichier `.env` dans le dépôt ou les journaux de CI.
- Aucun nom de domaine, adresse IP ou donnée personnelle réels. Utiliser `vocal.example.org`
  et les adresses de documentation (`192.0.2.0/24`).
- Pas de runner auto-hébergé, pas de `pull_request_target`.
- Actions tierces épinglées par SHA de commit.
- Ne jamais publier de release, pousser un tag ou modifier les réglages du dépôt : c'est le
  rôle du propriétaire. Seule exception : la création du dépôt (tâche T1.0).

## Honnêteté sur les tests

La CI n'a ni micro ni haut-parleurs. Tout ce qui demande du matériel est inscrit dans
`docs/tests-manuels.md` avec la procédure et l'état « à faire ». Ne jamais déclarer réussi un
test non exécuté.
