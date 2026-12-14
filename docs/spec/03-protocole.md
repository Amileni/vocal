# Protocole (version 1)

## Connexion QUIC

- ALPN : `vocal/1`. TLS 1.3. Port UDP 4433 par défaut.
- Keep-alive 5 s, expiration d'inactivité 15 s.
- Reconnexion côté client : 0,5 s, 1 s, 2 s, 4 s, 8 s puis toutes les 10 s, avec ±20 % d'aléa.
  Un refus d'authentification arrête les tentatives.

## Flux

Le premier octet envoyé sur un flux bidirectionnel ouvert par le client donne son type :

| Octet | Flux | Phase |
| --- | --- | --- |
| `0x01` | contrôle (un seul par connexion, priorité haute) | 1 |
| `0x02` | envoi de fichier (priorité basse) | 3 |
| `0x03` | téléchargement de fichier (priorité basse) | 3 |

Type inconnu : le serveur réinitialise le flux.

Sur le flux de contrôle, chaque message est `u32` gros-boutiste (longueur) puis le protobuf
`ClientMessage` ou `ServerMessage`. Longueur maximale : 1 Mio ; au-delà, fermer la connexion.

Ordre imposé : `Hello`, puis une authentification, puis le reste. Tout autre message avant
l'authentification ferme la connexion. Délai d'authentification : 10 s.

## Compatibilité

Ne jamais réutiliser ni renuméroter un champ de `vocal.proto` : utiliser `reserved`.
Un changement incompatible incrémente `PROTOCOL_VERSION` et l'ALPN.

## Voix : datagrammes QUIC

Entiers gros-boutistes. Charge utile Opus : 1 à 1000 octets.

Client → serveur (8 octets d'en-tête) :

| Octets | Champ |
| --- | --- |
| 0 | version = 1 |
| 1 | drapeaux : `0x01` fin de prise de parole, `0x02` stéréo ; bits inconnus ignorés |
| 2..4 | numéro de séquence `u16`, +1 par paquet, reboucle |
| 4..8 | horodatage `u32` en échantillons à 48 kHz, reboucle |

Serveur → client (12 octets) : les mêmes 8 octets, puis `u32` identifiant de session de
l'émetteur (octets 8..12). L'émetteur est déduit de la connexion, jamais du paquet reçu.

## Règles de relais

Le serveur jette le paquet, sans fermer la connexion, si : version ≠ 1 ; charge vide ou
> 1000 octets ; émetteur hors d'un salon, sans droit `SPEAK` ou mis en sourdine par le serveur ;
plus de 250 datagrammes dans la dernière seconde. Sinon il l'envoie à tous les autres membres
du salon qui ne sont pas en mode « casque coupé ».

Tampon d'envoi des datagrammes : 16 Kio, les plus anciens sont abandonnés. La voix n'est jamais
retransmise ni mise en file d'attente.

## Fichiers (phase 3)

- Envoi : type `0x02`, une trame `UploadRequest`, réponse `UploadAccepted` ou `Error`, puis
  exactement `size` octets ; le serveur vérifie taille et BLAKE3 et répond `UploadDone`.
- Téléchargement : type `0x03`, une trame `DownloadRequest`, réponse `DownloadHeader` puis les
  octets. Les droits sont vérifiés à chaque demande.

## Rattrapage (phase 3)

Chaque création, modification ou suppression de message ajoute un événement avec un numéro `seq`
croissant, global au serveur. Le client garde le dernier `seq` appliqué et envoie
`Sync { after_seq }` après authentification. Le serveur répond par lots de 500 (`has_more`),
filtrés par les droits actuels, puis pousse les événements en direct.

Un accès nouvellement accordé à un salon ne rejoue pas les anciens `seq` : le client charge
alors l'historique avec `GetHistory`. Un accès retiré supprime le salon du cache local.

## Salons en phase 1

Pas de base de données : le serveur crée un salon par profil audio, d'identifiant 1 à 5 dans
l'ordre `Voice`, `LowLatency`, `Eco`, `Music`, `Lossy`. Tout est permis. `DevAuth` donne
`user_id = session_id` ; il est refusé si `dev_key` est vide.

## Puits de test (phase 1)

Un flux de type `0x7F` envoie des octets que le serveur lit et jette, en priorité basse. Accepté
seulement si `dev_key` n'est pas vide. Sert à mesurer la voix pendant un transfert.

## HTTP (phase 2)

| Route | Rôle |
| --- | --- |
| `GET /healthz` | `200` si le serveur et la base répondent |
| `GET /invite/{token}` | page : création du compte et lien de téléchargement |
| `POST /api/v1/invites/redeem` | `{token, username, password}` → `201` |
| `GET /download` | redirige vers `download_url` |

Le HTTP écoute derrière un reverse proxy qui termine le HTTPS. Les limites par IP utilisent
`X-Forwarded-For` uniquement si la connexion vient d'un proxy listé dans `trusted_proxies`
(clé de configuration ajoutée en phase 2).
