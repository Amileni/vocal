# Deployment

Two supported modes, with the same binary and the same configuration.

## Without Docker

- Release binary, `config.example.toml`, and `contrib/vocal-server.service` (systemd,
  dedicated user, automatic restart).

## With Docker

- `docker/Dockerfile` builds from this repository: `rust:<version>-trixie` then
  `debian:trixie-slim` with `ca-certificates`, non-root user (UID 10001), `/data` volume,
  `ENTRYPOINT ["vocal-server", "--config", "/data/config.toml"]`.
- `docker/compose.yml`: one service, `network_mode: host` (no Docker NAT on voice),
  `restart: unless-stopped`, read-only file system outside `/data`, `cap_drop: [ALL]`, no
  access to the Docker socket.
- The data directory belongs to UID 10001: give the command in the documentation.
- `docker/smoke.sh`: start the container with a temporary configuration, check that it is
  still running after 10 s, logs the certificate fingerprint, is not root and stops in less
  than 5 s.

## Common to both modes

- Only UDP port 4433 is forwarded on the router. The HTTP port (phase 2) is reached by the
  reverse proxy, which terminates HTTPS. Voice does not go through the proxy.
- Read-only certificate. With certbot or Nginx Proxy Manager, the files in `live/` are links
  to `archive/`: give access to both directories of the certificate concerned and document
  the read permissions of the key.
- Backup (phase 3): `vocal-server backup <directory>` (consistent copy of the database and the
  files); restoring is tested in CI.
- `docs/installation.md` in English: installation in both modes, update, rollback, backup.
