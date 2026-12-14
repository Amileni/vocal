# Manual tests

| ID | Procedure | Status | Result |
| --- | --- | --- | --- |
| S-01 | On Debian 13, install the server with the steps at the top of `contrib/vocal-server.service` (dedicated `vocal` user, `/etc/vocal/config.toml` with `data_dir = "/var/lib/vocal"`). `systemctl start vocal-server`; `journalctl -u vocal-server` shows `vocal-server listening` and the fingerprint; `/var/lib/vocal/tls/` belongs to `vocal`. `systemctl restart vocal-server` keeps the same fingerprint; `systemctl stop vocal-server` ends without error. | to do | |
