# Phases 2 à 6

Avant chaque phase, détailler `docs/plans/phase-N.md` au format de la phase 1.

| Phase | Contenu | Terminé quand |
| --- | --- | --- |
| 2 Vocal utilisable | lien vers le code source dans « À propos » et sur la page d'invitation (AGPL) ; SQLite et migrations ; comptes, sessions, invitations, page web ; salons persistants ; groupes Administrateur, Tous, Membre ; application Tauri (salons, qui parle, PTT et détection de voix, réglages audio, volume par personne) ; traitements audio ; installeur et mise à jour signés ; suppression de `DevAuth` et du puits `0x7F` | un ami installe et parle en moins de 5 min ; M-03 < 60 ms |
| 3 Chat complet | messages, édition, suppression, réponses, mentions, non-lus ; rattrapage `Sync` ; images et fichiers avec quota ; sauvegarde et restauration | un absent récupère tout ; restauration testée. **Bascule des amis** |
| 4 Groupes et administration | groupes cumulables avec badges, droits par salon, panneau d'administration (messages protobuf 40 à 99), journal d'audit, Modérateur et Invité | tous les cas de `05` passent ; aucune action possible sans le droit, testé côté serveur |
| 5 Android | PWA (chat et photos), WebSocket portant les mêmes messages protobuf, Web Push avec réglage tout / mentions (défaut) / rien | message et notification reçus sur un vrai téléphone |
| 6 Bots | webhooks entrants, API à jeton, SDK Rust, commandes « / », identité et droits propres, limites de débit | un bot d'exemple en conteneur séparé répond à une commande |

## À demander au propriétaire avant la phase concernée

- Phase 2 : nom définitif, icône, clés de signature des mises à jour.
- Phase 4 : faut-il reprendre les salons et droits du serveur TeamSpeak actuel ?
- Phase 6 : quels bots en premier ?
