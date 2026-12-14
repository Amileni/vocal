# Déploiement

Deux modes pris en charge, avec le même binaire et la même configuration.

## Sans Docker

- Binaire de la release, `config.example.toml`, et `contrib/vocal-server.service` (systemd,
  utilisateur dédié, redémarrage automatique).

## Avec Docker

- `docker/Dockerfile` construit depuis ce dépôt : `rust:<version>-trixie` puis
  `debian:trixie-slim` avec `ca-certificates`, utilisateur non root (UID 10001), volume `/data`,
  `ENTRYPOINT ["vocal-server", "--config", "/data/config.toml"]`.
- `docker/compose.yml` : un service, `network_mode: host` (pas de NAT Docker sur la voix),
  `restart: unless-stopped`, système de fichiers en lecture seule hors `/data`,
  `cap_drop: [ALL]`, aucun accès au socket Docker.
- Le dossier de données appartient à l'UID 10001 : commande à donner dans la documentation.
- `docker/smoke.sh` : démarrer le conteneur avec une configuration temporaire, vérifier qu'il
  tourne encore après 10 s, journalise l'empreinte du certificat, n'est pas root et s'arrête en
  moins de 5 s.

## Commun aux deux modes

- Seul le port UDP 4433 est redirigé sur la box. Le port HTTP (phase 2) est joint par le reverse
  proxy, qui termine le HTTPS. La voix ne passe pas par le proxy.
- Certificat en lecture seule. Avec certbot ou Nginx Proxy Manager, les fichiers de `live/` sont
  des liens vers `archive/` : donner accès aux deux dossiers du certificat concerné et documenter
  les droits de lecture de la clé.
- Sauvegarde (phase 3) : `vocal-server backup <dossier>` (copie cohérente de la base et des
  fichiers) ; la restauration est testée en CI.
- `docs/installation.md` en français : installation dans les deux modes, mise à jour, retour
  arrière, sauvegarde.
