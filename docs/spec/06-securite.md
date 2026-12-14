# Sécurité

Le serveur est exposé à Internet. Toute entrée est hostile.

## Transport

- TLS partout. Il n'existe aucune option « accepter tout certificat ».
- Avec un certificat public : vérification standard du nom.
- Avec le certificat auto-signé : le serveur journalise son empreinte SHA-256 et le client
  l'exige (`--fingerprint`, puis mémorisée).
- `tls_cert` et `tls_key` sont rechargés quand le fichier change (contrôle toutes les 60 s).

## Comptes (phase 2)

- Identifiant : 3 à 32 caractères `[a-z0-9_.-]`. Mot de passe : 10 à 128 caractères.
- Argon2id : mémoire 19 Mio, 2 itérations, parallélisme 1.
- Jeton de session : 32 octets aléatoires, stocké haché (SHA-256), 90 jours glissants,
  révocable. Côté Windows : gestionnaire d'identifiants.
- Invitation : 32 octets, usage unique, 7 jours.
- 5 échecs par minute par couple (IP, identifiant), puis refus temporaire. Même message et
  même durée de réponse pour un compte inconnu.
- Premier administrateur : code à usage unique affiché au premier démarrage.

## Limites

| Objet | Limite |
| --- | --- |
| Connexions non authentifiées simultanées | 20 |
| Messages de contrôle | 30 par seconde par session |
| Texte d'un message | 4000 caractères |
| Fichier | 25 Mio (configurable) |
| Image décodée | 8000 × 8000 pixels, 64 Mio de mémoire |

## Fichiers et interface (phase 3)

- Type détecté par le contenu. SVG et HTML : jamais affichés, seulement téléchargés.
- Métadonnées retirées des images sans les réencoder ; miniature réencodée en WebP, 800 px.
- Nom de fichier du client jamais utilisé comme chemin.
- Markdown sans HTML brut. CSP stricte dans la webview, aucun contenu distant chargé
  automatiquement. Commandes Tauri limitées au strict nécessaire.

## Journaux

Jamais de mot de passe, jeton, invitation ni contenu de message.
