# Décisions

| Date | Question | Choix | Raison |
| --- | --- | --- | --- |
| 2026-12-14 | Licence du dépôt | AGPL-3.0-only | choix du propriétaire |
| 2026-12-14 | Organisation du code | un seul dépôt | choix du propriétaire |
| 2026-12-14 | Exécution du serveur | binaire autonome et Docker | choix du propriétaire |
| 2026-12-14 | Nom et emplacement du dépôt | `github.com/Amileni/vocal`, public | nom par défaut du plan (T1.0) |
| 2026-12-14 | Version de Rust | `1.100.1` épinglée dans `rust-toolchain.toml` | dernière stable au moment de T1.1 ; reproductible, mise à jour par PR |
| 2026-12-14 | Noms des crates | paquets `vocal-<dossier>` (`vocal-protocol`…), `publish = false` | noms uniques et explicites ; rien n'est publié sur crates.io |
| 2026-12-14 | Licence des crates du dépôt dans `cargo deny` | crates privées ignorées (`[licenses.private]`) | l'AGPL ne figure pas dans la liste des licences autorisées pour les dépendances ; nos crates ne sont pas publiées |
| 2026-12-14 | Dépendances entre crates vides | ajoutées par la tâche qui s'en sert | Cargo signale les dépendances inutilisées |
