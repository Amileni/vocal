# Manual tests

| ID | Procedure | Status | Result |
| --- | --- | --- | --- |
| S-01 | On Debian 13, install the server with the steps at the top of `contrib/vocal-server.service` (dedicated `vocal` user, `/etc/vocal/config.toml` with `data_dir = "/var/lib/vocal"`). `systemctl start vocal-server`; `journalctl -u vocal-server` shows `vocal-server listening` and the fingerprint; `/var/lib/vocal/tls/` belongs to `vocal`. `systemctl restart vocal-server` keeps the same fingerprint; `systemctl stop vocal-server` ends without error. | to do | |
| C-01 | Server on one machine, `vocal-cli` from the CI artifacts on a Linux PC and a Windows PC on another network. Bob (Windows): `join Voice --output received.wav` with `--fingerprint` from the server log. Alice (Linux): `join Voice --input speech.wav` (48 kHz speech recording) without `--fingerprint` after a first connection with it. `received.wav` plays the speech intelligibly, with no gap longer than a word; the fingerprint is not asked again. | to do | |
