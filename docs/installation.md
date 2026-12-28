# Installing vocal

`vocal-server` runs as a standalone binary or in Docker, with the same binary and the same
configuration file ([`config.example.toml`](../config.example.toml)). Both modes are described
below; the addresses are examples (`vocal.example.org`, `192.0.2.10`).

## Common to both modes

- **Network:** forward only **UDP port 4433** on the router to the server. Voice and control
  both use it (QUIC). The HTTP port (phase 2) is reached by the reverse proxy on the same
  machine and is never forwarded.
- **Certificate:** with `tls_cert` and `tls_key` empty, the server creates a self-signed
  certificate in `data_dir/tls/` and logs its SHA-256 fingerprint at startup
  (`vocal-server listening ... fingerprint=<64 hex digits>`). Clients pass it once with
  `--fingerprint`, then remember it. Keep `data_dir` between updates, otherwise the fingerprint
  changes and every client refuses the new one.
- **Public certificate (optional):** with certbot or Nginx Proxy Manager, the files in
  `live/<name>/` are links to `archive/<name>/`, so the server needs read access to **both**
  directories, and the private key is readable by root only by default. Give the server's user
  (`vocal`, or UID 10001 in Docker) read access, for example with ACLs that also cover renewed
  files:

  ```bash
  sudo setfacl -R -m u:10001:rX /etc/letsencrypt/live /etc/letsencrypt/archive
  sudo setfacl -R -d -m u:10001:rX /etc/letsencrypt/archive
  ```

  Then set `tls_cert = "/etc/letsencrypt/live/vocal.example.org/fullchain.pem"` and
  `tls_key = "/etc/letsencrypt/live/vocal.example.org/privkey.pem"`. The key stays readable by
  that user only: never make it world-readable.
- **Accounts (phase 2):** everyone logs in with a username and a password; the development
  key of phase 1 is gone. A configuration file that still has a `dev_key` line is refused at
  startup: delete that line. Accounts are created from invitation links, see below.

## Reverse proxy, first administrator and invitations

The HTTP listener (`http_listen`, `127.0.0.1:8080` by default) serves the invitation pages. If
another service already uses that port (Docker's host network shares the machine's ports), the
server stops at startup with `cannot listen on 127.0.0.1:8080`: pick a free port. Put
it behind the reverse proxy that already terminates HTTPS on the machine, for example with
Nginx:

```nginx
server {
    listen 443 ssl;
    server_name vocal.example.org;
    # ssl_certificate ... as for your other sites
    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    }
}
```

In `config.toml`:

- `public_url = "https://vocal.example.org"`: the start of every invitation link, and the
  host shown on the page as the address to type in the application (with the QUIC port).
  Empty, links start with `http://<http_listen>`, which only works on the machine itself.
- `trusted_proxies = ["127.0.0.1"]`: the addresses (or CIDR ranges) of the reverse proxy.
  Only connections from them may set `X-Forwarded-For`; the per-address limit on invitations
  (10 attempts a minute) uses it. With an empty list, every request counts as the proxy's
  address.
- `download_url`: where the page's download button and `/download` lead (the releases page).

**First administrator:** at startup, as long as no account is an administrator, the server
writes a single-use invitation link into `data_dir/first-admin.url` (readable by its user
only) and logs only that path. Read it (`sudo cat /var/lib/vocal/first-admin.url`, or
`/opt/vocal/data/first-admin.url` with Docker), open the link, choose a username and a
password: the account is an administrator and the file disappears. A restart before that keeps
the same link, rewritten with the current `public_url`; an unused link expires after 7 days and a new one is written at the next start.

**Inviting a friend:** an administrator (or anyone with the *Manage users* permission) clicks
**Invite** in the application, next to the server name, then **Copy** and sends the link. Each
link creates one Member account and expires after 7 days. The friend opens it, chooses a
username and a password, installs the application, then clicks **Open in vocal**: the
application opens with the server address, the fingerprint (self-signed certificate) and the
username filled in, and only the password is left to type. The page also lists these values for
typing by hand.

## Installing the application (Windows)

Download `vocal-setup-x86_64-windows.exe` from the latest release (the invitation page's
download button leads there) and run it. It installs for the current user only, without
administrator rights, in `%LOCALAPPDATA%\vocal`, and downloads Microsoft WebView2 if Windows
does not have it yet (Windows 10 and 11 usually do).

The installer is not signed with a code-signing certificate yet, so **Microsoft Defender
SmartScreen** may show "Windows protected your PC": click **More info**, check that the
application is `vocal-setup-x86_64-windows.exe`, then **Run anyway**. Compare the file with
`SHA256SUMS` from the same release if in doubt (`Get-FileHash vocal-setup-x86_64-windows.exe`
in PowerShell).

On the sign-in screen, type the server address from the invitation page with its port
(`vocal.example.org:4433`), the fingerprint if the page shows one, the username and the
password. The application remembers the server and the sign-in (in the Windows Credential
Manager, never the password).

**Updates:** at each start the application checks the latest release. When a newer version is
signed with the project's key, a banner offers it: **Install and restart** downloads it,
checks its signature and restarts the new version; settings and the sign-in are kept. **Later**
hides the banner until the next start. Uninstall from Windows Settings > Apps; settings stay in
`%APPDATA%\io.github.amileni.vocal`.

## Channels

The server starts with three channels: "Lobby", "Low latency" and "Music". An administrator
changes them in the application, with a right-click on a channel or beside the list: new
channel, new sub-channel, edit (name, audio profile and bitrate), delete.

The command line does the same **with the server stopped** (the commands refuse to run while a
server uses the same `data_dir`):

```bash
sudo -u vocal vocal-server --config /etc/vocal/config.toml channel list
sudo -u vocal vocal-server --config /etc/vocal/config.toml channel add "Games" --parent 1 --profile low-latency
sudo -u vocal vocal-server --config /etc/vocal/config.toml channel rename 3 "Concerts"
sudo -u vocal vocal-server --config /etc/vocal/config.toml channel bitrate 1 128
sudo -u vocal vocal-server --config /etc/vocal/config.toml channel remove 4
```

Profiles: `voice` (default), `low-latency`, `eco`, `music`, `lossy`. The bitrate is 16 to
384 kb/s (`default`: the profile's own, 96 for `voice`); `channel add` takes `--bitrate` too.
`--parent` takes a top channel: sub-channels go one level deep. Removing a channel removes its
sub-channels. With Docker, run the same commands in a one-off
container with the same volume: `docker compose stop`, then `docker compose run --rm vocal-server channel list`
(the image already passes `--config /data/config.toml`), then `docker compose start`.

## With Docker

Requirements: Docker Engine with the Compose plugin, on Linux.

```bash
sudo mkdir -p /opt/vocal/data && cd /opt/vocal
sudo curl -fsSLo compose.yml https://raw.githubusercontent.com/Amileni/vocal/main/docker/compose.yml
sudo curl -fsSLo data/config.toml https://raw.githubusercontent.com/Amileni/vocal/main/config.example.toml
```

In `data/config.toml`, set `data_dir = "/data"` (the path inside the container; the default
`"data"` would mean `/data/data`):

```bash
sudo sed -i 's|^data_dir = .*|data_dir = "/data"|' /opt/vocal/data/config.toml
```

Then, **after** every file is in place, give the data directory to the container's user,
UID 10001 (otherwise the server stops with `cannot create data_dir ... Permission denied`),
and start:

```bash
sudo chown -R 10001:10001 /opt/vocal/data
sudo docker compose up -d
sudo docker compose logs | grep fingerprint
```

The service uses the host network (no Docker NAT on voice), restarts unless stopped, has a
read-only file system outside `/data`, drops every capability and has no access to the Docker
socket. With a public certificate, add its directories as read-only volumes, for example
`- /etc/letsencrypt:/etc/letsencrypt:ro`, and use the same paths in `config.toml`.

Until the first release is published, the image is not on `ghcr.io` yet: build it from a
clone of the repository: prepare `docker/data/config.toml` as above (`data_dir = "/data"`,
then `chown -R 10001:10001 docker/data`), then run
`docker compose -f docker/compose.yml build` and `docker compose -f docker/compose.yml up -d`.

**Update:** `sudo docker compose pull && sudo docker compose up -d`.

**Rollback:** pin the previous version in `compose.yml` (`image: ghcr.io/amileni/vocal:0.1.0`),
then `sudo docker compose up -d`. Versions are listed on the repository's Releases page.

## Without Docker

Requirements: Linux x86_64 with systemd. The release binary is static, so it runs on any
distribution.

1. Download `vocal-server-x86_64-linux`, `config.example.toml`, `vocal-server.service` and
   `SHA256SUMS` from the Releases page, then check them:

   ```bash
   sha256sum -c SHA256SUMS --ignore-missing
   ```

2. Install, following the steps at the top of `vocal-server.service`:

   ```bash
   sudo useradd --system --home-dir /var/lib/vocal --shell /usr/sbin/nologin vocal
   sudo install -m 0755 vocal-server-x86_64-linux /usr/local/bin/vocal-server
   sudo install -d -m 0750 -o root -g vocal /etc/vocal
   sudo install -m 0640 -o root -g vocal config.example.toml /etc/vocal/config.toml
   # In /etc/vocal/config.toml: data_dir = "/var/lib/vocal".
   sudo install -m 0644 vocal-server.service /etc/systemd/system/
   sudo systemctl daemon-reload && sudo systemctl enable --now vocal-server
   journalctl -u vocal-server | grep fingerprint
   ```

   systemd creates `/var/lib/vocal` for the `vocal` user. With a public certificate, use
   `u:vocal` instead of `u:10001` in the ACL commands above.

**Update:** keep the current binary, install the new one, restart:

```bash
sudo cp /usr/local/bin/vocal-server /usr/local/bin/vocal-server.previous
sudo install -m 0755 vocal-server-x86_64-linux /usr/local/bin/vocal-server
sudo systemctl restart vocal-server
```

**Rollback:** `sudo cp /usr/local/bin/vocal-server.previous /usr/local/bin/vocal-server`, then
`sudo systemctl restart vocal-server`.

## Backup

`vocal-server backup <directory>` makes a consistent copy **while the server runs**:

```bash
sudo -u vocal vocal-server --config /etc/vocal/config.toml backup /var/backups/vocal/2026-12-21
sudo docker compose exec vocal-server vocal-server --config /data/config.toml backup /data/backups/2026-12-21
```

The directory must be new or empty; on Linux it is made readable by the server's account only
(mode 0700, the database and the key 0600). It holds:

- `vocal.db`: the database (an SQLite online backup): accounts, channels, permissions, devices,
  and the chat as the server stores it;
- `files/`: the attached files the database refers to;
- `mls-external-sender.key`: the key the server uses to remove members from encryption groups;
- `manifest.json`: the schema version, the date and the number of files.

It never holds the TLS certificate or key: a restored server keeps its own (the self-signed
one in `data_dir/tls/`, or yours), and clients keep trusting it if it is the same.

**What a backup reveals.** Messages and files are end-to-end encrypted: the database and
`files/` hold only ciphertext, and no key to read it. Someone with a backup learns what the
server itself knows (account names, password hashes, channels, who wrote when, sizes), never a
message, a file name or a file's content. Keep backups as private as the server: password
hashes and the external sender key are in them.

**Restore** with the server **stopped** (the command refuses to run while a server uses the
same `data_dir`):

```bash
sudo systemctl stop vocal-server
sudo -u vocal vocal-server --config /etc/vocal/config.toml restore /var/backups/vocal/2026-12-21
sudo systemctl start vocal-server
# Docker:
sudo docker compose stop
sudo docker compose run --rm vocal-server restore /data/backups/2026-12-21
sudo docker compose start
```

The restore checks the backup first: a backup made by a newer server, or one that misses a
file, is refused, and `data_dir` stays as it was. It then replaces the database, the files and
the external sender key, and starts a new chat history: clients that reconnect forget the
encryption groups they had, create new ones, and read the messages of the backup again through
their key backups. Messages sent after the backup are not on the server any more; each device
keeps the ones it had in its old local cache, apart from the new history.

**A restore undoes every change made after the backup**, security changes included: a device
revoked since then is active again, an account that changed its chat password or reset its
identity is back on the old password and identity key, a disabled account or a revoked session works again. After
a restore, revoke those devices and sessions again, and ask the people concerned to reset
their identity again if they had to.

A plain copy of the whole `data_dir` with the server stopped (for example
`sudo tar -czf vocal-data.tar.gz -C /var/lib vocal`, or `-C /opt/vocal data` with Docker) is
also a complete backup, certificate included.

A server refuses to start on a database written by a newer version
(`the database schema is version N, newer than this server supports`): after a rollback,
restore the backup taken before the update.
