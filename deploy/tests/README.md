# Tests of the deployment scripts

```
bash deploy/tests/run-all.sh
```

One command, under Git Bash on Windows and under bash on Linux. Each `test-*.sh` runs a real script of `deploy/` against stand-in binaries (`fake/rclone`, `age`, `pg_basebackup`, `pg_ctl`, `psql`, `uname`) that sit first on `PATH`. These tests prove control flow only: which exit code a script returns, which object it keeps or deletes, what it leaves on disk. They prove nothing about age, rclone, PostgreSQL, systemd, Caddy certificates or any provider; the runbook's checklist "Not run, for the first deploy" lists what only a real server can show.

`test-headers.sh` runs `scripts/check-headers.sh` and the archive path rules against a real Caddy serving a local copy of `deploy/Caddyfile`, with a stand in for `snd`; it says SKIPPED without Caddy.

`test-archive-spellings.sh` runs a local copy of `deploy/Caddyfile` in front of a real `snd` on a scratch PostgreSQL cluster, makes an export, and asks the media host for the archive written with dot segments, empty segments and escapes: each must be answered as the clean path is. It needs caddy, `PG_BIN_DIR` and a built `snd` (`SND_BIN`), and says SKIPPED without them.
