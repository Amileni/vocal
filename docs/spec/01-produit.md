# Produit

## But

Remplacer un serveur TeamSpeak pour un groupe d'amis : 5 connectés en général, 10 au maximum.
Priorités dans l'ordre : facilité pour les amis, qualité audio, faible latence.

## Cibles

- Serveur : Linux x86_64 (Debian 13), en binaire autonome ou dans Docker, derrière une box en
  fibre avec IP fixe.
- Client : Windows 10 et 11, x86_64.
- Chat mobile : Android (application web installable), sans vocal.

## Exigences

| ID | Exigence | Phase |
| --- | --- | --- |
| F1 | Salons vocaux hiérarchiques, push-to-talk et détection de voix | 2 |
| F2 | Volume et sourdine par utilisateur | 2 |
| F3 | Chat texte par salon, lisible sans rejoindre le vocal | 3 |
| F4 | Images collées ou glissées, affichées dans le chat | 3 |
| F5 | Messages conservés sur le serveur ; rattrapage à la reconnexion | 3 |
| F6 | Compte par utilisateur (identifiant, mot de passe), créé sur invitation | 2 |
| F7 | Groupes cumulables affichés comme badges, configurables | 4 |
| F8 | Administration du serveur depuis l'application | 4 |
| F9 | Chat Android avec notifications | 5 |
| F10 | Bots via API et webhooks | 6 |
| N1 | Relais d'un paquet vocal : < 1 ms au 99e centile | 1 |
| N2 | Latence bouche-à-oreille : < 60 ms en médiane (fibre) | 1 |
| N3 | Vocal et chat sans aucun service externe (hors notifications) | 1 |
| N4 | Un conteneur ; un port UDP (voix) et un port HTTP derrière reverse proxy | 2 |
| D1 | Le serveur se lance sans Docker, avec un seul binaire et son fichier de configuration | 1 |
| D2 | Le même serveur tourne dans Docker, lancé par `docker compose` | 1 |
| N5 | De l'invitation au vocal en moins de 5 minutes, sans réglage réseau | 2 |

La bascule des amis a lieu à la fin de la phase 3.

Conséquences pour le serveur (aucun code propre à Docker) : configuration dans un fichier,
journaux sur la sortie standard, arrêt propre sur SIGTERM, exécution sans les droits root, aucune
écriture hors de `data_dir`.

## Hors périmètre

Vidéo, partage d'écran, fédération, chiffrement de bout en bout, clients Linux et macOS, iPhone,
vocal sur mobile ou navigateur, messages privés et recherche dans l'historique (plus tard),
plugins exécutés dans le serveur (plus tard).

## Décisions fermées

- L'administrateur peut lire le chat.
- L'audio est traité hors de la webview, en Rust.
- Le serveur ne décode jamais la voix.
