# Runbook

How to install, start, upgrade, roll back, back up, restore and operate one `snd` deployment on a fresh Debian or Ubuntu server. It implements DESIGN 3.1, 4.1, 4.6, 4.13, 4.14, 6.3 and 6.4, THREAT-MODEL AS1, AS2 and AS5, and PRD section 8. The files it installs are in `deploy/`; every setting in them cites the DESIGN section it implements.

The legal runbooks of PRD section 7 (the breach runbook, the child sexual abuse material runbook with its named human on call, the processing register, the answers to the lawyer questions) are the maintainers' and are not in this file. Where an alert below says "follow the legal runbook", that document is meant.

## Not run, for the first deploy

This file and `deploy/` were written on a Windows machine. Nothing below was executed on Linux, and no restore drill was run or timed. The owner ticks each line on the real server and writes the date and the result beside it. What was run locally, and how, is listed after the checklist.

- [ ] Debian or Ubuntu package names and versions of section 3, step 1 exist for the chosen release: PostgreSQL 18 from the PostgreSQL project's apt repository, Caddy from its apt repository, `age`, `restic`, `rclone`, `ffmpeg` with `libx264`, and the Debian packages `prometheus-node-exporter`, `prometheus-postgres-exporter` and `prometheus-blackbox-exporter`.
- [ ] The kernel route of step 3 gives 6.2 or later on the chosen release (the backports kernel on Debian 12, or Debian 13, or the Ubuntu HWE kernel; the kernel lists of the distributions were not looked up on a machine).
- [ ] The release tarball of step 2 builds on the build machine, copies, verifies and unpacks as written.
- [ ] `deploy/snd.service`: the unit starts, `systemctl status snd` is active, and `systemd-analyze security snd.service` shows no exposure the file did not choose.
- [ ] Under that unit, an image upload and a video upload both finish, so Landlock, seccomp and FFmpeg work together with `ProtectSystem=strict`, `PrivateDevices`, `RestrictNamespaces` and the address family list (DESIGN 4.9.5 has never run on Linux either). `journalctl --namespace=snd -u snd` shows no killed or refused worker.
- [ ] `deploy/check-landlock.sh http://127.0.0.1:9091/metrics` passes on the production kernel, and `sn_media_sandbox_weak` reads 0 (THREAT-MODEL AS5).
- [ ] `MemoryHigh=14G` and `MemoryMax=16G` hold under a media burst: `systemctl show snd -p MemoryCurrent -p MemoryPeak` stays below them with 4 image and 2 video jobs running.
- [ ] Group access: the `caddy` user reads `/var/lib/snd/blobs` through group `snd` (UMask 0027), and `scripts/check-headers.sh` returns 200 on a blob. If the design question in section 3, step 5 is decided the other way, redo this line.
- [ ] Exports: an export archive written by `snd` under `/var/lib/snd/blobs` is mode 0640 (`stat -c '%a %U:%G'`), `find /var/lib/snd -perm /o+rwx` prints nothing, and `scripts/check-headers.sh` with the archive URL as third argument prints `private, no-store`. The media host sends `snd` exactly the archive layout, `/m/<2 hex>/<2 hex>/<64 hex>.tar` (the `@export` block of the Caddyfile), which refuses a link past its expiry, and answers 404 to every other path that names a `.tar`, in any case or encoding, never serving it from the blob folder; if archives answer 502, `snd` is not reachable at 127.0.0.1:8080.
- [ ] Caddy on the real names: certificates are issued, HTTP/3 answers, a WebSocket and an SSE stream pass through `/api/*` and arrive as they are sent, and the app page is compressed (`curl -sI -H 'Accept-Encoding: zstd' https://<app name>/`).
- [ ] `scripts/check-headers.sh` against staging with a real `.bin` blob and a real `.tar` archive prints `all checks passed`.
- [ ] `deploy/roles.sql` with password files (step 6) runs on the production PostgreSQL 18 as the `postgres` user, and `ps` shows no password during the run. The Windows run proved the backquoted `cat` works there; a Linux psql was not tried.
- [ ] `deploy/postgresql.conf.d/snd.conf` loads on the production PostgreSQL 18 with `shared_buffers = 16GB` (it parsed on a Windows PostgreSQL 18), the `local` lines of `deploy/pg_hba.conf` and the map of `deploy/pg_ident.conf` load (`select * from pg_hba_file_rules where error is not null` is empty; they could not be tried on Windows), and `ss -ltn` shows PostgreSQL on 127.0.0.1 only (AS2).
- [ ] postgres_exporter connects as `postgres_exporter` through the peer map (step 12), and `pg_stat_archiver_failed_count` appears in its metrics. The operating system user in `deploy/pg_ident.conf` (`prometheus`) is the one the Debian package really runs as.
- [ ] `archive_command` works: `select * from pg_stat_archiver` shows `archived_count` rising and `failed_count` 0, and an object `wal/<segment>.gz.age` and its `.sha256` appear off site within 60 seconds of a write.
- [ ] Re-archiving after a crash: a crash between an upload and PostgreSQL's record of it is hard to stage, so run `snd-wal-archive` by hand twice on one segment as the `postgres` user. The second run exits 0 and uploads nothing; a segment with other content under the same name exits 1.
- [ ] A WAL object really is age encrypted: the first bytes of the downloaded object are an age header and it opens only with the private key.
- [ ] `restore_command` failure modes on a real PostgreSQL 18: with the key file made unreadable (mode 0000) a restore stops with a fatal error and does NOT start the server on the base backup alone; with a segment object deleted off site, recovery ends at that point and the replay check of section 8 fails. The scripts' exit codes (255 for a failure, 1 for a missing segment) were tested against stand-ins only.
- [ ] `snd-basebackup.timer`, `snd-blobs-backup.timer` and `snd-backup-prune.timer` are enabled (section 4, step 8) and each service has run once by hand to success. `snd-backup-prune.service` was run only after a base backup with its marker existed.
- [ ] `restic snapshots` lists a snapshot, and after 8 days no snapshot older than 7 days is left (`restic forget --keep-within 7d --prune` ran).
- [ ] A rollback with the old binary on a database that holds a newer additive migration starts and serves (section 6; the code was read, it was not tried).
- [ ] The restore drill of section 8 ran once, start to finish, on a restore machine, and its elapsed time is written here: ______ s (target 14,400 s, DESIGN 6.3). The blob half, `restic restore`, took ______ s. Date ______. Repeat every 90 days.
- [ ] `promtool check rules deploy/alerts/snd.rules.yml` passes, each rule was fired once (a stopped `snd`, a filled test disk, and so on) and reached the pager, and the two job alerts fire for the first dead job of a kind (kill a test job of a kind that never died before).
- [ ] The off-site provider is entered in the processing register (DESIGN 6.3).

What was run locally, on the development machine (Windows 11, PostgreSQL 18, Caddy 2.11.9, Git Bash):

- `bash deploy/tests/run-all.sh` runs the real backup scripts, `snd-run` and `check-landlock.sh` against stand-in binaries, `deploy/roles.sql` against a scratch PostgreSQL 18 cluster, `deploy/Caddyfile` against a real Caddy with `scripts/check-headers.sh`, and the alert rules file through a YAML parser. The stand-in tests prove control flow only (exit codes, which object is kept or deleted, what is left on disk). They prove nothing about age, rclone, restic, systemd or a provider.
- `deploy/Caddyfile`: `caddy validate` passes; with the two names, the two ports and the paths replaced and `auto_https off`, the real Caddy served a scratch web folder and a scratch blob folder, and `scripts/check-headers.sh` printed `all checks passed` against it, including the headers, the compression and the export archive.
- `deploy/roles.sql`: applied to a scratch PostgreSQL 18 cluster with password files, twice (the second run changed nothing); a missing or empty file stopped it before any role was made. Earlier in the revision, `snd migrate` as `snd_owner` applied every migration and `snd serve` ran as `snd_app` with `deploy/config.example.toml` (paths and ports changed); `snd_app` was refused `DELETE` on `audit_log`, `CREATE` in the schema, and any database but `snd`.
- `deploy/pg_hba.conf` host lines and `deploy/postgresql.conf.d/snd.conf` loaded in that scratch cluster. `bash -n` passes on every script.
- `deploy/alerts/snd.rules.yml`: parses as YAML, 13 rules for the 13 entries of DESIGN 4.14 plus 2 additions. No `promtool` was available, so no expression was evaluated.

## 1. What runs where

| Process | Runs as | Listens | Unit |
|---|---|---|---|
| `caddy` | `caddy` | 80, 443 (TCP and UDP) | the package's `caddy.service` |
| `snd serve` | `snd` | 127.0.0.1:8080 and metrics 127.0.0.1:9091 | `deploy/snd.service` |
| `postgres` | `postgres` | 127.0.0.1:5432 | the package's unit |
| backups | `postgres` (WAL, base, retention), `root` (blobs) | none | `deploy/backup/*.service` and `*.timer` |
| exporters | `prometheus` | 127.0.0.1 only (node 9100, postgres 9187) | the Debian packages' units |

One `snd serve` per storage root and database (DESIGN 4.13). Never start a second one.

## 2. Placeholders and where each real value comes from

| Placeholder | Where it appears | Real value comes from |
|---|---|---|
| `app.example.org`, `media.example.org` | `deploy/Caddyfile`, `config.toml` | the two DNS names the owner registers; both point at this server |
| the `[operator]` keys | `config.toml` | you: the legal name, contact, supervisory authority and country of whoever runs this instance (section 12) |
| `https://example.org/source` | `http.source_url` | the address where the source of the deployed version is published (AGPL-3.0 section 13); also `SN_SOURCE_URL` at web build time |
| the two database passwords | `/etc/snd/env`, `/etc/snd/migrate.env`, `roles.sql` | generated on the server in step 6 into files, kept in the owner's password manager |
| age key pair | `/etc/snd-backup/age-recipients.txt` | `age-keygen` on the owner's own computer; only the public line goes to the server (step 11) |
| `SND_OFFSITE`, `RESTIC_REPOSITORY`, the rclone credentials | `/etc/snd-backup/env`, `rclone.conf` | the off-site storage provider the owner picks; the provider is a processor (DESIGN 6.3) |
| restic password | `/etc/snd-backup/restic-password` | generated in step 11, a copy in the password manager; without it the blob backups cannot be read |
| `mountpoint="/"`, the network `device` filter | `deploy/alerts/snd.rules.yml` | `findmnt -T /var/lib/snd` and `ip -br link` on the server |
| pager route for `severity: page` | Alertmanager | the owner's on-call arrangement |

No secret is in `deploy/`, in this file, or in the repository. Never put one on a command line, in a ticket, a log or a shell history: every secret below is created into a file by a redirect and read by a program from that file.

The restore key, which opens every WAL file and base backup, lives only in `/var/lib/postgresql/snd-restore/age-key.txt` while a restore or a drill runs: owner `postgres`, mode 0400, in a folder owned by `postgres` with mode 0700, so the postgres user (the one that runs `restore_command`) reads it and nobody else does, root aside. It is removed when the restore is done (section 8). It is never in `/root`, which the postgres user cannot read.

## 3. Install on a fresh Debian or Ubuntu server

Target: the machine class of DESIGN 3.1 (16 vCPU, 64 GiB, NVMe, Linux 6.2 or later, systemd). Log in as root or use `sudo`. Do the steps in order.

1. **Packages.** `apt update`, then `apt install ca-certificates curl gnupg openssl gzip rsync sudo ufw chrony ffmpeg age restic rclone prometheus-node-exporter prometheus-postgres-exporter prometheus-blackbox-exporter`. Then add the PostgreSQL project's apt repository (its `apt.postgresql.org.sh` script from the `postgresql-common` package sets it up) and install `postgresql-18`, and add Caddy's official apt repository (caddyserver.com/docs/install, Debian section) and install `caddy`. These repository steps and the package names were written from the vendors' documentation and not run. Check FFmpeg has the encoder DESIGN 4.9 needs: `ffmpeg -encoders 2>/dev/null | grep libx264`. In `/etc/default/prometheus-node-exporter` set `ARGS="--collector.systemd"` and restart it (the alert `SndBackupUnitFailed` reads systemd unit states). Prometheus and Alertmanager run wherever the owner runs monitoring (DESIGN 4.14 leaves the tool to the operator).

2. **The release files.** `deploy/`, `scripts/` and the binaries reach the server in one tarball built from a signed tag (THREAT-MODEL T42). On the build machine, with Rust 1.98.0 as `rust-toolchain.toml` says:
   ```
   tag=<the signed tag>
   git verify-tag "$tag" && git checkout "$tag"
   cargo build --locked --release -p sn-server
   SN_SOURCE_URL=<the source address> npm --prefix web run build:release
   stage=$(mktemp -d)/snd-$tag
   mkdir -p "$stage/web"
   cp target/release/snd "$stage/snd"
   cp -r web/build/. "$stage/web/"
   cp -r deploy scripts docs "$stage/"
   tar -C "$(dirname "$stage")" -czf "snd-$tag.tar.gz" "snd-$tag"
   sha256sum "snd-$tag.tar.gz"
   ```
   `build:release` refuses to build while a legal page is still a placeholder; `build:wasm` needs the wasm-bindgen tools its own message names. Write down the printed hash. Copy the tarball to the server with `scp` into `/root`, then on the server:
   ```
   sha256sum /root/snd-<tag>.tar.gz          # must equal the hash written down on the build machine
   install -d -m 0755 /opt/snd/releases
   tar -C /opt/snd/releases -xzf /root/snd-<tag>.tar.gz
   chown -R root:root /opt/snd/releases/snd-<tag>
   ln -sfn /opt/snd/releases/snd-<tag> /opt/snd/current
   ```
   From here on `/opt/snd/current` is the release: its folders are readable by every user (0755, no secret in them), so `sudo -u postgres psql -f /opt/snd/current/deploy/roles.sql` works. Keep the previous release folders for a rollback (section 6). Build on a build machine, never on the server.

3. **Kernel and clock.** `uname -r` must be 6.2 or later. Run `/opt/snd/current/deploy/check-landlock.sh`; fix a failure before going on. A boot parameter `lsm=` that leaves out `landlock` is one cause. A kernel older than 6.2 is the other: Debian 12 ships 6.1, so install the kernel of bookworm-backports (add `deb http://deb.debian.org/debian bookworm-backports main` to the sources, then `apt install -t bookworm-backports linux-image-amd64`, reboot), or use Debian 13 (kernel 6.12); Ubuntu 22.04 has the 6.8 HWE kernel (`linux-generic-hwe-22.04`) and Ubuntu 24.04 ships 6.8. These kernel versions are from memory of the distributions' lists and unverified: read `uname -r` after the reboot. `timedatectl show -p NTPSynchronized` must say `yes` (`chrony` from step 1): `snd` refuses to start when the clock is more than 60 s behind its newest id (DESIGN 4.2.1).

4. **Firewall.** Allow 22 (from the operator's address if possible), 80, 443 TCP and 443 UDP; deny the rest: `ufw default deny incoming`, `ufw allow 22/tcp`, `ufw allow 80/tcp`, `ufw allow 443/tcp`, `ufw allow 443/udp`, `ufw enable`. PostgreSQL, 8080, 9091, 9100 and 9187 are never opened.

5. **Users and directories.**
   ```
   useradd --system --home-dir /var/lib/snd --shell /usr/sbin/nologin snd
   install -d -o snd -g snd -m 0750 /var/lib/snd
   install -d -o root -g snd -m 0750 /etc/snd
   usermod -aG snd caddy
   install -d -o root -g root -m 0755 /srv/snd/web
   install -d -m 0755 /usr/local/lib/snd /usr/local/lib/snd/backup
   install -m 0755 /opt/snd/current/snd /usr/local/bin/snd
   install -m 0755 /opt/snd/current/deploy/snd-run /usr/local/lib/snd/snd-run
   rsync -rlp --no-times /opt/snd/current/web/ /srv/snd/web/
   snd --version
   ```
   Group `snd` lets Caddy read `/var/lib/snd/blobs` (DESIGN 4.6). `snd` runs with UMask 0027 (`deploy/snd.service`), so every file and folder it creates is group readable and closed to others: files 0640, folders 0750, and that includes the export archives that `snd` writes into `blobs/` (`std::fs::File::create` in `sn-privacy`, which is mode 0666 minus the umask). `blob_key.secret` is created 0600 and the group never reads it. The blobs folder therefore holds users' personal exports as well as media: it must never be world readable. `find /var/lib/snd -perm /o+rwx` must print nothing; check it after the first start and after any restore. The open design question for the owner is the other way to give Caddy access, an ACL on `blobs/` alone.

6. **PostgreSQL and the roles.** Install the configuration, then create the roles with passwords that go through files only:
   ```
   install -m 0640 -o postgres -g postgres /opt/snd/current/deploy/postgresql.conf.d/snd.conf /etc/postgresql/18/main/conf.d/snd.conf
   install -m 0640 -o postgres -g postgres /opt/snd/current/deploy/pg_hba.conf /etc/postgresql/18/main/pg_hba.conf
   install -m 0640 -o postgres -g postgres /opt/snd/current/deploy/pg_ident.conf /etc/postgresql/18/main/pg_ident.conf
   install -d -o postgres -g postgres -m 0700 /run/snd-setup
   for f in owner app; do install -m 0400 -o postgres -g postgres /dev/null /run/snd-setup/$f.pw; done
   openssl rand -hex 24 > /run/snd-setup/owner.pw
   openssl rand -hex 24 > /run/snd-setup/app.pw
   systemctl reload postgresql@18-main
   sudo -u postgres psql -X -v db=snd -v owner_pw_file=/run/snd-setup/owner.pw -v app_pw_file=/run/snd-setup/app.pw -f /opt/snd/current/deploy/roles.sql
   ```
   Only reload PostgreSQL now: `snd.conf` turns on WAL archiving, which needs a restart and calls a script installed in step 11, so the restart waits for step 11. The file is written for 64 GiB of RAM; on a smaller staging machine, lower `shared_buffers`, `effective_cache_size` and `maintenance_work_mem` first. `roles.sql` never changes a role that exists, so a second run is harmless, and it stops before creating anything when a password file is missing or empty. `psql` reads the two files itself; the passwords are on no command line and in no process list, and the run turns statement logging off for itself, so they reach no PostgreSQL log. The same run creates the role `postgres_exporter`, member of `pg_monitor` only and with no password: `pg_hba.conf` lets it in over the local socket and nowhere else (step 12).

7. **Configuration and secret files.** `cp /opt/snd/current/deploy/config.example.toml /etc/snd/config.toml`, then edit: `http.public_origin`, `http.source_url`, `storage.public_media_prefix` (the media name, ending `/m/`), `auth.rp_id` (the app name, no scheme) and `auth.rp_origin`. Leave `environment = "production"`, `node_id = 1`, `cli_node_id = 2`, `media.allow_weak_sandbox = false`, `http.dev_serve_media = false` and the 29 `limits` rows as they are: the file refuses to start with a weak sandbox on Linux, an unknown key, or a missing or extra limit row (DESIGN 4.13). `auth.signup_mode = "invite"` is the closed beta setting of PRD section 8. Then the two secret files, created closed from the start and filled by the shell's own `printf`, which puts no password in any other program's arguments:
   ```
   chown root:snd /etc/snd/config.toml && chmod 0640 /etc/snd/config.toml
   ( umask 077
     printf 'SND_DATABASE_URL=postgres://snd_app:%s@127.0.0.1:5432/snd\n' "$(cat /run/snd-setup/app.pw)" > /etc/snd/env
     printf 'SND_MIGRATE_DATABASE_URL=postgres://snd_owner:%s@127.0.0.1:5432/snd\n' "$(cat /run/snd-setup/owner.pw)" > /etc/snd/migrate.env )
   ```
   Both files are mode 0600, owner root. `snd.service` loads `/etc/snd/env` only; `migrate.env` is never given to `snd serve`, so the server never holds the owner's credentials. Copy the two passwords into the password manager (`cat /run/snd-setup/app.pw`), then `rm -r /run/snd-setup`.

8. **Migrate.** `/usr/local/lib/snd/snd-run /etc/snd/migrate.env migrate --config /etc/snd/config.toml`. The wrapper `snd-run` runs `snd` as the `snd` user with the variables of the one env file you name, so the URL reaches `snd` through its environment and never through an argument. It prints `migrations applied`. A line saying the database holds a migration this binary lacks means a newer release migrated it: run that release or restore an older backup (section 6).

9. **Caddy.** `sed -e 's/media\.example\.org/<media name>/g' -e 's/app\.example\.org/<app name>/g' /opt/snd/current/deploy/Caddyfile > /etc/caddy/Caddyfile`, then `caddy validate --config /etc/caddy/Caddyfile` and `systemctl restart caddy` (a restart, not a reload, so the new membership of group `snd` from step 5 takes effect). The `file` matcher on `/_app/immutable/*` keeps the year of caching off a 404 (DESIGN 4.6). Certificates come from Caddy's automatic HTTPS, so both names must already resolve to this server and 80 and 443 must be open.

10. **The service.** `cp /opt/snd/current/deploy/journald@snd.conf /etc/systemd/journald@snd.conf`, then `cp /opt/snd/current/deploy/snd.service /etc/systemd/system/` and `systemctl daemon-reload`. The first file is the 30 day log retention of section 12. Do not enable it yet; section 4 starts it.

11. **Backups.** Do this before the first user exists.
    a. Scripts: `install -m 0755 /opt/snd/current/deploy/backup/snd-wal-archive /opt/snd/current/deploy/backup/snd-wal-fetch /opt/snd/current/deploy/backup/snd-basebackup /opt/snd/current/deploy/backup/snd-blobs-backup /opt/snd/current/deploy/backup/snd-backup-prune /opt/snd/current/deploy/backup/snd-restore-drill /usr/local/lib/snd/backup/`. The restore scripts are installed on every machine so `restore_command` never names a missing file (a missing script exits 127 and recovery aborts).
    b. Settings: `install -d -o root -g postgres -m 0750 /etc/snd-backup`, then `install -m 0640 -o root -g postgres /opt/snd/current/deploy/backup/env.example /etc/snd-backup/env` and edit the three PLACEHOLDER lines.
    c. The rclone remote: write `/etc/snd-backup/rclone.conf` (`rclone config` on the owner's computer, then copy the file; mode 0640 root:postgres). `sudo -u postgres rclone --config /etc/snd-backup/rclone.conf lsd offsite:` must list the provider's buckets.
    d. The age key pair, on the owner's computer, never on the server: `age-keygen -o snd-backup-key.txt`. It prints the public key. Put that one line in `/etc/snd-backup/age-recipients.txt` (0644). Keep `snd-backup-key.txt` offline in two places (the password manager and one other); without it no WAL or base backup can be read, and anyone who has it can read all of them.
    e. The restic repository: `install -m 0600 /dev/null /etc/snd-backup/restic-password && openssl rand -base64 32 > /etc/snd-backup/restic-password`, copy the password into the password manager, then `sh -c 'set -a; . /etc/snd-backup/env; set +a; restic init'`.
    f. Restart PostgreSQL (`systemctl restart postgresql@18-main`) and confirm archiving: `sudo -u postgres psql -c 'select archived_count, failed_count, last_archived_wal from pg_stat_archiver'`.
    g. Units: `cp /opt/snd/current/deploy/backup/*.service /opt/snd/current/deploy/backup/*.timer /etc/systemd/system/` and `systemctl daemon-reload`. Do not enable the timers yet: section 4, step 8 enables them after the first start, so the blob unit never runs before `/var/lib/snd/blobs` exists and the retention never runs before a base backup with its marker exists.
    h. Alert rules: give `/opt/snd/current/deploy/alerts/snd.rules.yml` to Prometheus (`rule_files`), run `promtool check rules` on it, and set the PLACEHOLDER mountpoint and device filter.

12. **postgres_exporter.** The alert `SndWalArchiveFailing` needs `pg_stat_archiver_failed_count`. The role `postgres_exporter` and its `pg_hba.conf` and `pg_ident.conf` lines came with step 6; the map names the operating system user `prometheus`, which the Debian package `prometheus-postgres-exporter` runs as (check: `ps -o user= -C prometheus-postgres-exporter`; if it differs, edit `/etc/postgresql/18/main/pg_ident.conf` and reload PostgreSQL). Point the exporter at the socket in `/etc/default/prometheus-postgres-exporter`: `DATA_SOURCE_NAME='user=postgres_exporter host=/run/postgresql dbname=postgres'` (no password), then `systemctl restart prometheus-postgres-exporter`. Check the connection as that user: `sudo -u prometheus psql -h /run/postgresql -U postgres_exporter -d postgres -c 'select failed_count from pg_stat_archiver'`, and `curl -s 127.0.0.1:9187/metrics | grep pg_stat_archiver_failed_count`. The role can read the statistics views and nothing of the data. The package's variable name and file were not checked on a machine.

## 4. First start

1. `systemctl enable --now snd`. Watch it: `journalctl --namespace=snd -f` (the unit writes to its own journal namespace, step 10 and section 12). A healthy start logs `listening`, then `serving`, within about 2 seconds (PERFORMANCE P11).
2. What listens: `ss -ltn` must show 8080 and 9091 on 127.0.0.1 only and 5432 on 127.0.0.1 (THREAT-MODEL AS1, AS2). Nothing else may listen but 22, 80, 443 and the exporters on 127.0.0.1. `find /var/lib/snd -perm /o+rwx` prints nothing.
3. Probes, from the server: `curl -s http://127.0.0.1:8080/api/v1/readyz` prints `ok`; `curl -s http://127.0.0.1:8080/api/v1/meta` shows `"signup_mode":"invite"`, `"video_enabled":true`, `"chat_enabled":true`, `"ranked_enabled":true`. `"video_enabled":false` with the sandbox on means the sandbox is below Full: run `/opt/snd/current/deploy/check-landlock.sh http://127.0.0.1:9091/metrics` and read its first failure.
4. Through Caddy: `curl -sI https://<app name>/` answers 200 with a `content-security-policy` header.
5. The audit anchor. On a first deployment the log is empty and anchors itself at the first `audit.verify`. If the log already holds rows and no anchor exists, `sn_audit_chain_broken` reads 1: check why (a restore, a copied database), then run `/usr/local/lib/snd/snd-run /etc/snd/env admin accept-audit-log --config /etc/snd/config.toml --by "<your name>"` (DESIGN 4.3.1). A chain that does not verify is never accepted.
6. Headers: `/opt/snd/current/scripts/check-headers.sh https://<app name>/ https://<media name>/m/<a .bin blob path> [https://<media name>/m/<an export .tar path>]` must print `all checks passed`. A blob exists after the first upload and an archive after the first export; before it, run with `-` for the second argument.
7. The first administrator. `/usr/local/lib/snd/snd-run /etc/snd/env admin create-invites --config /etc/snd/config.toml --count 1` prints a code (the closed beta needs an invite to sign up). Sign up in the app with it, then run `/usr/local/lib/snd/snd-run /etc/snd/env admin grant-role --config /etc/snd/config.toml --username <name> --role admin`. More invites for the beta (PRD section 8: at least 14 days, at most 200 users) come from `create-invites`.
8. Backups on. Post a photo from a phone and a desktop first. Then run each unit once and read it: `systemctl start snd-basebackup.service` (waits until done), `systemctl start snd-blobs-backup.service`, `systemctl start snd-backup-prune.service` (it needs the base backup's marker, so it comes last), and `systemctl status` of each. Look at the off-site folder: `wal/`, `base/` and the restic repository must each hold something, and the newest `base/*.ok` holds a line `start_segment=...`. Only now: `systemctl enable --now snd-basebackup.timer snd-blobs-backup.timer snd-backup-prune.timer`.

## 5. Upgrade

A release is a signed tag. Migrations are additive within a release and a destructive change ships in two releases (DESIGN 6.4), so the old binary can run against the new schema.

1. Build the tarball for the tag on the build machine (section 3, step 2). Read the migration numbers the release adds in the repository at the tag: sqlx applies a migration numbered below the newest applied one without complaint, so check the new numbers are above the old ones.
2. Take a fresh base backup first so the restore point is minutes old: `systemctl start snd-basebackup.service` and wait for it.
3. Unpack beside the old release (section 3, step 2, without moving the link yet): `/opt/snd/releases/snd-<new tag>`. Keep `/opt/snd/releases/snd-<old tag>` for a rollback.
4. Migrate with the new binary: `SND_BIN=/opt/snd/releases/snd-<new tag>/snd /usr/local/lib/snd/snd-run /etc/snd/migrate.env migrate --config /etc/snd/config.toml`. The old server keeps running during a migration of additive changes.
5. Swap and restart: `cp /usr/local/bin/snd /usr/local/bin/snd.prev`, `install -m 0755 /opt/snd/releases/snd-<new tag>/snd /usr/local/bin/snd`, `rsync -rlp --no-times /opt/snd/releases/snd-<new tag>/web/ /srv/snd/web/` (no `--delete`: a browser that has the old page still loads its old chunks until it revalidates, and a chunk missing then would fail the page), `ln -sfn /opt/snd/releases/snd-<new tag> /opt/snd/current`, `systemctl restart snd`. A restart takes under 2 seconds (DESIGN 6.4). Once a month remove chunks no release uses any more: `find /srv/snd/web/_app/immutable -type f -mtime +30 -delete` (`--no-times` stamps every chunk of a release with the day it was copied, so a chunk the current build still names is never older than its last upgrade).
6. Check: section 4 steps 3, 4 and 6, `snd --version`, and no new alert for 15 minutes.

Kill switches and config edits go through the same restart; they are section 9.

## 6. Rollback

Decide by what the release did.

- **The release applied no migration, or only additive ones (the normal case).** Put the old binary back: `mv /usr/local/bin/snd.prev /usr/local/bin/snd`, `ln -sfn /opt/snd/releases/snd-<old tag> /opt/snd/current`, copy the old web build over `/srv/snd/web` with the same `rsync -rlp --no-times`, `systemctl restart snd`. `snd serve` never migrates, and reading the code it does not check the migration table, so additive migrations leave the old binary working. Do not run the old `snd migrate`: it reports that the database holds a migration it lacks and changes nothing.
- **The release's migration cannot be worked around** (a destructive step was shipped, which the two release rule forbids, or data was damaged). Restore the database to the point just before the upgrade: use the base backup of step 2 of the upgrade and the WAL up to the recorded time (section 8, with `recovery_target_time`). Rows written since are lost; say so to the owner before you do it.
- **Web only.** Copy the old build over `/srv/snd/web`; nothing else changes.

After any rollback, `/usr/local/lib/snd/snd-run /etc/snd/env admin verify-audit --config /etc/snd/config.toml` must say `audit chain intact`.

## 7. Backup

What runs (DESIGN 6.3), all unattended, all alerting on failure:

| What | How | When | Kept | Recovery point |
|---|---|---|---|---|
| PostgreSQL WAL | `archive_command` runs `snd-wal-archive`: gzip, age, a hash object, `rclone copyto --immutable` | every segment, and one at least every 60 s while the database is written (`archive_timeout`) | 30 days (WAL 31) | 60 seconds |
| PostgreSQL base | `snd-basebackup.timer` 02:30: `pg_basebackup` tar, gzip, age, `rclone rcat`, then a `.ok` marker holding the WAL start segment | nightly | 30 days | |
| Blobs, anchor, blob key | `snd-blobs-backup.timer` 03:30: `restic backup`, then `restic forget --keep-within 7d --prune` | nightly | 7 days, so a deleted file leaves the off-site copy within 7 days | 24 hours for media |
| Retention of PostgreSQL backups | `snd-backup-prune.timer` 05:00 | daily | | |

Retention is not by age alone. `snd-backup-prune` never deletes the newest base backup that has its `.ok` marker, however old, nor any WAL from that backup's start segment on; it deletes base backups older than 30 days and WAL older than 31 days beside that. With no base backup that has a marker it deletes nothing and fails, so a month of failed base backups cannot erase the last good one (the unit fails and `SndBackupUnitFailed` pages). A marker written by an older script, with no start segment, keeps all WAL. Because the newest base backup with a marker is never deleted, a run of failed base backups leaves that one in place past 30 days, and the WAL from its start segment on with it, so rows an erasure removed from the live database can outlive 30 days in the off-site copy until a new base backup succeeds.

RAID 1 covers one disk loss only; it is not a backup. `audit_anchor.json` and `blob_key.secret` live in `/var/lib/snd`, outside the database, so the blob snapshot carries both (restic encrypts them like the blobs). The blobs folder also holds users' export archives, so the snapshot does. It leaves out the private files (`*.priv`, the photos of Instants): a deleted photo is never in the off-site copy, a photo kept as evidence is on the server only, and a restore brings back the Instants' rows without their photos, which then show as unavailable. The database backups are a separate matter: base backups (30 days) and the WAL (31 days) keep the rows of an Instant its author deleted, with caption, opens, reactions and photo key but no photo bytes, until they age out. They are not purged on request; erasure of such a row follows the retention of those backups.

Check by hand, weekly, until you trust it:

- `systemctl list-timers 'snd-*'`: each timer has a last and a next run.
- `rclone lsf offsite:<path>/base --include '*.ok' | tail -n 1`: the newest marker is less than 26 hours old.
- `sudo -u postgres psql -c 'select last_archived_time, failed_count from pg_stat_archiver'`: the time is less than 2 minutes old on a busy day, `failed_count` does not grow.
- `restic snapshots` with the settings of `/etc/snd-backup/env` loaded: one per night, none older than 7 days.
- The size of `pg_wal`: `du -sh /var/lib/postgresql/18/main/pg_wal`. A growing `pg_wal` means archiving is failing (alert `SndWalArchiveFailing`).

After a crash, PostgreSQL may call `archive_command` again for a segment that already went up. `snd-wal-archive` keeps a hash of each segment's plaintext beside the encrypted object: the same content again is a success and uploads nothing. A segment that exists off site with other content is refused (exit 1, nothing replaced) and `archive_command` then fails until you look: that is a timeline problem (two servers archiving to one place) or a damaged object, never routine. An object with no hash beside it is refused too.

## 8. Restore, and the restore drill

The restore drill runs before the beta and every 90 days (DESIGN 6.3). Its target is a recovery time of 4 hours by hand. The drill does the PostgreSQL half with a script, on a restore machine that is not the production server, because it needs the age private key and that key never lives on the production server.

### The key on a restore machine

The key sits where only the postgres user reads it, because `restore_command` runs as `postgres`:
```
install -d -o postgres -g postgres -m 0700 /var/lib/postgresql/snd-restore
# from the owner's computer: scp snd-backup-key.txt root@<restore machine>:/var/lib/postgresql/snd-restore/age-key.txt
chown postgres:postgres /var/lib/postgresql/snd-restore/age-key.txt
chmod 0400 /var/lib/postgresql/snd-restore/age-key.txt
```
When the restore or the drill is over, remove it: `shred -u /var/lib/postgresql/snd-restore/age-key.txt && rmdir /var/lib/postgresql/snd-restore`. Not in `/root`: the postgres user cannot read there, and an unreadable key stops recovery (see below) instead of letting it end early.

### How `restore_command` fails

`snd-wal-fetch` is the `restore_command`. PostgreSQL 18 (documentation 19.5.5, `restore_command`) reads a non zero exit as "this file is not in the archive" and ends recovery there, and only a signal or a shell error aborts it; in practice an exit status above 125 aborts. So the script exits 1 only when the segment is really not in the archive (and the archive answers and holds other segments), and exits 255 for everything else: a network or provider error, an unreadable key, an object that does not decrypt, a missing setting. Recovery then stops with a fatal error in the PostgreSQL log and the server does not start. Read the line that starts `snd-wal-fetch:` in `journalctl -u postgresql@18-main`, fix the cause, and start again (`recovery.signal` is still there). Never remove `restore_command` or `recovery.signal` to get the server up: that opens the database at the base backup and silently loses everything after it.

### The drill

1. Prepare a restore machine: the same Debian or Ubuntu release, `postgresql-18`, `age`, `rclone`, `restic`, installed as in section 3 steps 1 and 2, and `install -m 0755` of the six scripts of step 11 a. Copy `/etc/snd-backup/env` and `rclone.conf` there (set `PG_BIN`). Put the private key as in "The key on a restore machine".
2. Start the clock and run:
   ```
   install -d -o postgres -g postgres -m 0700 /var/tmp/snd-drill
   sudo -u postgres env SND_AGE_IDENTITY=/var/lib/postgresql/snd-restore/age-key.txt /usr/local/lib/snd/backup/snd-restore-drill /var/tmp/snd-drill
   ```
   The script takes the newest base backup that has its `.ok` marker, extracts it, writes a minimal `postgresql.conf`, `pg_hba.conf` and `pg_ident.conf` into the scratch data directory (a Debian base backup holds none: Debian keeps them in `/etc/postgresql/18/main`), writes `recovery.signal` and the `restore_command`, and starts a scratch cluster on a socket in the scratch folder (no network, archiving off). It waits for recovery to end, for at most `SND_DRILL_WAIT_SECONDS` (default 14,400, the 4 hour target), and fails if the server stops or the time runs out. It then proves WAL was replayed: the last replayed position must reach the segment of the newest WAL object off site, else it fails with `recovery ended early`. It prints that position and the time of the last replayed commit, the migration count, the time of the newest audit row and the user count, and `restore drill took N s`. The scratch cluster is stopped when the script ends.
3. The blob half, as root, with the settings loaded: `sh -c 'set -a; . /etc/snd-backup/env; set +a; restic restore latest --tag snd-blobs --target /var/tmp/snd-drill-blobs'`, then time it. What this proves without the key and without `snd`: `restic` verifies its own checksums as it restores, `restic check --read-data-subset=5%` checks the repository, no restored file is empty (`find /var/tmp/snd-drill-blobs -type f -size 0` prints nothing), each file name is 64 hex digits and an extension, and the number of files is near `select count(*) from blobs` in the restored database (they differ by the blobs written since the snapshot). What it does not prove: that a file's bytes still match its name. A blob name is an HMAC-SHA256 of the bytes under `blob_key.secret` (which the snapshot restores too), and no tool here recomputes it. That link is checked only by running `snd` on the restored data (step 8 of a real restore: open a photo in the app and watch the sweep log).
4. Record the two times in the checklist at the top of this file, with the date. Delete the scratch folders, remove the private key from the restore machine. If the PostgreSQL half took more than 4 hours, say so to the owner: the target is missed.

### A real restore

Use this when the database or the machine is lost. Write down the time you start.

1. Stop the service: `systemctl stop snd`. Keep Caddy running; it answers 502 meanwhile. Tell the owner.
2. On the server (new or repaired), install as in section 3 up to step 11 d (the scripts, including `snd-wal-fetch`, the settings, the rclone remote), leaving PostgreSQL's data directory empty: `systemctl stop postgresql@18-main`, `mv /var/lib/postgresql/18/main /var/lib/postgresql/18/main.broken`, `install -d -o postgres -g postgres -m 0700 /var/lib/postgresql/18/main`. Put the age private key in place as in "The key on a restore machine".
3. Extract the newest base backup with its `.ok` marker, as the `postgres` user, and write down the newest WAL object name for the check in step 6:
   ```
   sudo -u postgres sh -c '. /etc/snd-backup/env; export RCLONE_CONFIG
   base=$(rclone lsf "$SND_OFFSITE/base" --include "*.ok" | sort | tail -n 1 | sed "s/\.ok$//")
   rclone cat "$SND_OFFSITE/base/$base.tar.gz.age" | age -d -i /var/lib/postgresql/snd-restore/age-key.txt | gunzip | tar -x -C /var/lib/postgresql/18/main
   rclone lsf "$SND_OFFSITE/wal" --include "*.gz.age" | sed -n "s/^[0-9A-F]\{8\}\([0-9A-F]\{16\}\)\.gz\.age$/\1/p" | sort | tail -n 1'
   ```
   The last line printed is the 16 digit position of the newest archived segment: call it `NEWEST`.
4. Set the recovery: `touch /var/lib/postgresql/18/main/recovery.signal` and add to `/var/lib/postgresql/18/main/postgresql.auto.conf` the lines `restore_command = 'SND_AGE_IDENTITY=/var/lib/postgresql/snd-restore/age-key.txt /usr/local/lib/snd/backup/snd-wal-fetch %f %p'` and `recovery_target_timeline = 'latest'` and `recovery_target_action = 'promote'`. Owner `postgres`, mode 0600 for both files. For a restore to a time (a bad release, a bad deletion) add `recovery_target_time = '2026-12-01 14:00:00+00'` before `recovery_target_action`; the recovery point is then the last WAL before that time. Debian keeps `postgresql.conf` and `pg_hba.conf` in `/etc/postgresql/18/main`, so they are already in place.
5. `systemctl start postgresql@18-main`. Follow `journalctl -u postgresql@18-main -f`. A line from `snd-wal-fetch` that says anything but "is not in the archive" for the one segment past the last, or a fatal error, means recovery stopped: see "How `restore_command` fails". Wait until it says the database system is ready to accept connections and `sudo -u postgres psql -Atc 'select pg_is_in_recovery()'` prints `f`. `snd` is still stopped and `pg_hba.conf` lets nobody else in, so nobody uses the database yet.
6. Prove that WAL was replayed before `snd` starts. `sudo -u postgres psql -Atc 'select pg_last_wal_replay_lsn(), pg_walfile_name(pg_last_wal_replay_lsn()), pg_last_xact_replay_timestamp()'` prints the last replayed position, its segment file name and the time of the last replayed commit. The last 16 characters of that file name must be equal to `NEWEST` or greater. For a restore to a time, the commit time must be just before the target. A smaller position, or no position at all, means recovery ended at the base backup or part way: do not start `snd`, stop PostgreSQL, read the log, and redo from step 2. While `restore_command` runs, archiving of the new timeline waits; after promotion `snd-wal-archive` starts sending the new timeline's WAL, so remove the private key only after `pg_stat_archiver` shows the new timeline archived (its `last_archived_wal` starts with `00000002`).
7. Blobs: `sh -c 'set -a; . /etc/snd-backup/env; set +a; restic restore latest --target / --tag snd-blobs'` as root. This puts `blobs/` (media and export archives), `audit_anchor.json` and `blob_key.secret` back under `/var/lib/snd`. Then `chown -R snd:snd /var/lib/snd && chmod 0600 /var/lib/snd/blob_key.secret && chmod -R g+rX,o-rwx /var/lib/snd`, and `find /var/lib/snd -perm /o+rwx` must print nothing.
8. The audit anchor. The anchor is from the last blob snapshot, at most a day old; a database restored to its latest state is newer than it, and the chain verifies. If you restored to an earlier time than the anchor, the log reads Broken: check why (you know why), move the old anchor aside (`mv /var/lib/snd/audit_anchor.json /var/lib/snd/audit_anchor.json.old`), and run `/usr/local/lib/snd/snd-run /etc/snd/env admin accept-audit-log --config /etc/snd/config.toml --by "<name>: restored to <time>"` (DESIGN 4.3.1). A chain that does not verify stays Broken.
9. `systemctl start snd`, then section 4 steps 3, 4 and 6 and `snd-run /etc/snd/env admin verify-audit --config /etc/snd/config.toml`. Open a photo in the app: that is the first check that a restored file's bytes match its name. Media uploaded since the last blob snapshot (up to 24 hours) is gone: rows may point at files that do not exist. They show as unavailable; `blob.gc` and the weekly sweep reconcile rows and files (DESIGN 4.6).
10. Remove the private key from the server (section 8, "The key on a restore machine"). Write down the elapsed time and what was lost, for the owner and for the breach runbook's judgement of whether anyone must be told.

## 9. Kill switches

All four live in `/etc/snd/config.toml` and apply on restart; start to ready is under 2 seconds (PRD section 8, PERFORMANCE P11). Open sockets end with the restart and clients reconnect.

Procedure for any of them:

1. Edit a copy: `cp /etc/snd/config.toml /etc/snd/config.new && $EDITOR /etc/snd/config.new`.
2. Check it before the restart, because a bad file stops `snd` from starting: `/usr/local/lib/snd/snd-run /etc/snd/env admin verify-audit --config /etc/snd/config.new`. It prints `audit chain intact` and exits 0 when the file loads; an unknown key or value exits 1 with the line and column.
3. `mv /etc/snd/config.new /etc/snd/config.toml && chown root:snd /etc/snd/config.toml && chmod 0640 /etc/snd/config.toml && systemctl restart snd`.
4. Confirm with `curl -s http://127.0.0.1:8080/api/v1/meta`.

| Switch | Set | What stops | `/meta` shows | Undo |
|---|---|---|---|---|
| `auth.signup_mode` | `"closed"` | New accounts, with or without an invite. Existing users sign in as before. | `"signup_mode":"closed"` | `"invite"` or `"open"` |
| `chat.enabled` | `false` | Chat routes and the WebSocket chat; the app hides chat. Posting, feed and profiles continue. | `"chat_enabled":false` | `true` |
| `media.video_enabled` | `false` | Video uploads and video processing; photos continue. | `"video_enabled":false` | `true` (it also reads false while the sandbox is below Full, whatever the file says) |
| `feed.ranked_enabled` | `false` | The ranked mode; feeds fall back to the non-profiled modes (chronological, popular). | `"ranked_enabled":false` | `true` |

Use `signup_mode = "closed"` first when abuse comes through new accounts, `chat.enabled = false` when a chat flaw is found or reported, `media.video_enabled = false` when transcoding is overloading the machine or a decoder flaw is reported, `feed.ranked_enabled = false` when ranked results misbehave. The signal that stops a rollout is in PRD section 8 (any guardrail of PRD section 5 breached for one hour, or a THREAT-MODEL section 9 test failing in production code).

## 10. Alerts

The rules are `deploy/alerts/snd.rules.yml`. Severity `page` wakes the on-call human; `ticket` waits for the working day. Each entry says what the alert means and the first thing to do. Throughout, `journalctl --namespace=snd -u snd -n 300 --no-pager` is the log, and `curl -s 127.0.0.1:9091/metrics` the metrics.

| Alert | Means | Do |
|---|---|---|
| `SndNotReady` (page) | `/api/v1/readyz` has failed for 2 minutes: the database did not answer `SELECT 1` within 500 ms, or `snd` is down. | `systemctl status snd postgresql@18-main`. If PostgreSQL is down, start it and read its log; if `snd` is down, read its log (systemd restarts it every 2 seconds without a limit while it fails). Out of connections or a lock pile: `sudo -u postgres psql -c 'select state, count(*) from pg_stat_activity group by 1'`. A full disk is `SndDiskLow`. |
| `SndJobDead` (ticket) | A background job of the named kind ran out of retries, including the first one of a kind that never died before. Media jobs are the usual case. | `sudo -u postgres psql snd -c 'select id, kind, attempts, last_error, finished_at from jobs where state = 3 order by finished_at desc limit 20'`. A bad upload is a user's problem and needs nothing; the same error on many jobs is a bug or a broken FFmpeg or sandbox: check `SndSandboxWeak` and `ffmpeg -version`. |
| `SndJobDeadHookFailed` (ticket) | The cleanup that runs when a job dies failed. | Same query; read `last_error` and the log lines around it. File the bug; the job is already marked dead. |
| `SndAuthBurstDropped` (ticket) | The set of names waiting for the failed login burst alert was full (4,096) and some names were dropped (THREAT-MODEL R-15). | A credential stuffing wave is likely. Check `sn_rate_limited_total{action="login"}` and the log's login failures; consider `auth.signup_mode = "closed"` if new accounts are the source. |
| `SndAuditChainBroken` (page) | The audit log does not verify: a row changed, was deleted, or the log does not match the anchor (`sn_audit_chain_broken = 1`). | Treat as a possible intrusion until shown otherwise. Run `snd-run /etc/snd/env admin verify-audit --config /etc/snd/config.toml`; it names the first bad row. Do not accept the log. If you know the cause (a restore, a lost anchor file), follow section 8, real restore, step 8; otherwise follow the breach runbook. |
| `SndAuditChainUnverified` (ticket) | No `audit.verify` has completed for 25 hours (`-1`). The daily job is not running. | Check that `snd` runs and the job runner is alive: `sn_jobs_claimed_total{kind="audit.verify"}` should rise daily; read the log for `audit.verify`. |
| `SndUrgentReport` (page) | An urgent report was filed (for example `illegal_csam`). | Open the moderation queue now and follow the legal runbook, whose named human is on call. Do not download or forward the content (THREAT-MODEL T47). |
| `SndSandboxWeak` (page) | The decoder sandbox is below Full, so `snd` refuses media (`sn_media_sandbox_weak = 1`). | `deploy/check-landlock.sh http://127.0.0.1:9091/metrics`. After a kernel update the new kernel may lack Landlock: reboot into a good kernel, or fix the `lsm=` parameter. Do not set `allow_weak_sandbox`: the file refuses it in production. Meanwhile `media.video_enabled = false` does not help for photos; photos are also refused, so tell users. |
| `SndDiskLow` (page) | Less than 15 percent of the disk holding `/var/lib/snd` is free. | `df -h`, then `du -xh --max-depth=2 /var/lib/snd /var/lib/postgresql`. A growing `pg_wal` is failing WAL archiving (`SndWalArchiveFailing`): fix that first, never delete `pg_wal` by hand. Otherwise `blob.gc` and the weekly sweep remove unreferenced blobs; if media itself has grown, order disk before the 5 percent floor (`media.min_free_disk_percent`) makes uploads fail with 503. |
| `SndResidentHigh` (ticket) | `snd`'s resident set has been above 2 GiB for 15 minutes; the caches should total near 1 GiB (DESIGN 3.6). | Compare `sn_feed_timelines_cached` and `sn_rate_limiter_keys` with their bounds. If it keeps growing, restart in a quiet hour (`systemctl restart snd`) and file a bug with the metrics from before the restart. `MemoryHigh` and `MemoryMax` in the unit are the backstop. |
| `SndEgressHigh` (ticket) | Egress above 600 Mbit/s for 15 minutes: the trigger to put a CDN in front of the media host (DESIGN 3.8). | The media host is already CDN ready (no cookie, same response for every viewer, a year of caching for media, Range support; export archives are `private, no-store` and a CDN must not cache them): create a pull zone with `https://<media name>` as the origin and change the media DNS name's target. Then run `scripts/check-headers.sh` against the CDN's address of a blob. |
| `SndHomeFeedSlow` (ticket) | Home feed p99 has been above its PERFORMANCE target (25 ms) for 15 minutes. | Check CPU and the database first (`sn_db_pool_in_use`, `pg_stat_activity`), then `sn_feed_build_total{source}` and `sn_feed_follower_cache_total{outcome}` for a cache that stopped hitting. If ranked mode is the cause, `feed.ranked_enabled = false` (section 9). |
| `SndWsSessionCheckFailing` (page) | WebSocket session checks have been failing for 5 minutes, so open sockets are unconfirmed and close with 1013 after `hub.unconfirmed_close_minutes` (10). | Almost always the database: see `SndNotReady`. If the database is healthy, read the log for `session check` lines and restart `snd` in the worst case; clients reconnect on their own. |
| `SndBackupUnitFailed` (page, an addition) | One of the backup units failed, so the off-site copy is going stale. `snd-backup-prune` failing with "no base backup with its .ok marker" means no base backup has finished: nothing was deleted, fix the base backup first. | `journalctl -u snd-basebackup.service -n 100` (or the unit named in the alert). Usual causes: the off-site provider's credentials or quota, a full disk, the age recipients file missing. Rerun the unit by hand once fixed. |
| `SndWalArchiveFailing` (page, an addition) | PostgreSQL could not archive a WAL segment, so `pg_wal` grows and the 60 second recovery point no longer holds. Needs postgres_exporter (section 3, step 12). | `sudo -u postgres psql -c 'select * from pg_stat_archiver'`, then run `/usr/local/lib/snd/backup/snd-wal-archive <path of the segment> <its name>` by hand as the `postgres` user to see the error. A refusal that says the segment is off site with other content is the case at the end of section 7. Fix before the disk fills. |

## 11. Routine checks

- After any kernel update and before the first start: `/opt/snd/current/deploy/check-landlock.sh`.
- After any Caddyfile or release change: `scripts/check-headers.sh https://<app name>/ https://<media name>/m/<blob> [<archive>]`. The script exits 0 when every check passed, 1 when one failed, 2 on bad usage or an unreachable URL.
- Every 90 days: the restore drill of section 8, with the result written in the checklist at the top.
- THREAT-MODEL AS1 and AS2: `ss -ltn` shows 8080, 9091 and 5432 on 127.0.0.1 only. `find /var/lib/snd -perm /o+rwx` prints nothing.
- Each month: `systemd-analyze security snd.service`, `apt list --upgradable`, a look at the processing register against the providers actually in use, and the old chunk cleanup of section 5, step 5.

## 12. Operator details, logs and HSTS

**Operator details.** The software cannot know who runs it, so the `[operator]` section of `/etc/snd/config.toml` is yours to fill in; `deploy/config.example.toml` shows every key, commented. The privacy notice, the terms, the imprint and the contact page show it, and `GET /meta` publishes it. On a production instance (`environment = "production"`, which is also what a file without the key means) `snd serve` refuses to start, whatever the sign up mode, until name, privacy_contact, supervisory_authority_name, country, transfers and contact_languages are given, and the error names the missing ones. `transfers` says where data goes outside the European Economic Area and on what safeguard (for example standard contractual clauses), and people can ask the privacy contact for a copy of it; write `none` only if your servers and every provider are inside the European Economic Area, because the page then states it in your name; `contact_languages` lists the languages you answer in; `processors` is optional and names the providers that handle data for you (the hosting and storage companies you use). A value counts as given only if it holds a letter or a digit, and a field with an invisible character is refused: a zero width space, a byte order mark, a bidirectional control, a soft hyphen and the like. The zero width non joiner and joiner are allowed only between two letters or combining marks (they are part of Persian, Urdu, Kurdish, Hindi, Bengali and other words), and a variation selector only right after a visible character (it is part of some Japanese names). Single line fields refuse the line and paragraph separators. An operator established outside the European Union also names a representative in `eu_representative` (GDPR article 27; DSA article 13). Only a development instance (`environment = "development"`) starts without them, with a warning. The privacy notice, the terms and the imprint take every figure they state (retention, minimum age, terms version) from `GET /meta`, so a changed value in the file changes the pages after a restart. You are the controller: read the privacy notice and its table of legal bases against your own situation and country, with a lawyer where you can, before you open the instance. The privacy contact is shown on the contact page as the way for people and for the authorities to reach you (articles 11 and 12 of Regulation (EU) 2022/2065); if you need a different address for the authorities, write it into `web/src/content/legal/contact.md` before the web build. A natural person may leave the postal address out where the law of their country allows it. Evidence a moderator preserves is held for `safety.evidence_hold_days` from that action. This version cannot extend a hold, so set the figure to the longest hold you expect to need.

**Logs, 30 days.** The privacy notice promises that logs which can name a user number are kept 30 days at most. snd writes no log file; it logs to stdout, and the shipped files enforce the limit: `LogNamespace=snd` in `snd.service` with `MaxRetentionSec=28day` and `MaxFileSec=1day` in `/etc/systemd/journald@snd.conf` (journald deletes whole files: 28 days of kept files, a file that closes each day and a day of slack before a deletion stay under the 30 days) (read them with `journalctl --namespace=snd`), and `roll_interval 24h` and `roll_keep_for 672h` (28 days, for the same reason) on Caddy's own log in the Caddyfile (create `/var/log/caddy`, owned by the caddy user). The Caddyfile writes no per request log on purpose; if you add one, it records visitors' internet addresses and you must change the notice. Raising either figure means changing the notice in the same release. The application logs hold no email address, no message content and no client internet address; Caddy's error lines can hold an internet address. Copies you make elsewhere are yours to limit.

**HSTS.** Both hosts send `Strict-Transport-Security: max-age=63072000; includeSubDomains`: two years, every subdomain of the domain. Every name under your domain must therefore serve HTTPS for two years. Do not add `preload` to the Caddyfile on a first deploy. Add it only when you are sure that every present and future subdomain will serve HTTPS, and only on the app host's registrable domain, then submit the domain to the preload list (hstspreload.org). That commits you: browsers ship the list, removal takes months, and until then a name you cannot serve over HTTPS is unreachable. `scripts/check-headers.sh` expects the value above without `preload`; change both together.

## 13. Learned ranking, only if you turn it on

Ranking by a learned model is off (`rank.enabled = false`) and the notice then says that Ranked orders by likes, comments, completed views and age. Turning it on changes what the notice says, so read this first.

1. Set `rank.enabled = true`, `rank.model_dir` and `rank.records_days` (from 1 to 90). The server refuses to start with ranking on and no `rank.records_days`; the key is ignored when ranking is off. `GET /api/v1/meta` then shows `"rank_configured":true` and `"rank_records_days"`, and `"rank_stage2":true` for as long as a model really orders the feeds. The notice, the terms and the first-run explanation say that records of views and reactions are used to train the ranking and give the days the files are kept; they say a model orders the feeds only while `rank_stage2` is true.
2. Rebuild the model at least every `rank.records_days` days: run `sn-eval export-features`, train, write the model files and the vector files into `rank.model_dir`, and restart `snd`. The notice promises the files made from the records stop being used after that span, so they must not outlive it.
3. Delete every file that carries a viewer id as soon as training has finished. That is `train.csv`, `valid.csv` and `test.csv` from `sn-eval export-features`, and `feed_impressions.csv`, `view_events.csv` and `engagement_events.csv`, the export `sn-eval vectors` and the review read (DESIGN 4.8.4). No job removes them, the notice says the operator deletes them, and the deletion is yours. Keep no copy in a backup, a shared folder or a notebook. `user_vectors.snv` in `rank.model_dir` holds one vector for each viewer id, and stays there while it is in use.
4. What the server checks. It dates the files by the oldest modification time among the model files and the vector files it loads, as your system dates them. At start it refuses them when that time is `rank.records_days` days old or more, and when a file is dated more than five minutes ahead (the error names the file; a smaller difference counts as dated now). Models with no vector files beside them are refused too, as a missing model, and the error names `user_vectors.snv` and `item_vectors.snv`: write both, or the server serves the plain feeds and says no model orders them. On every ranked request it compares the same time with the clock. When it is reached while the server runs, the server stops using the model for good until it restarts: one warning line is logged at that moment, the models and the user vectors are dropped from memory, `rank_stage2` in `GET /api/v1/meta` turns false while `rank_configured` stays true, and requests are counted as `result="stale_model"` on `sn_rank_requests_total`. Ranked then shows the home feed newest first and Reels by popularity (likes, comments, completed views and age), and the legal pages drop the sentences that say a model orders the feeds and keep the ones about the files. Nothing stops and the feeds keep working. A page the model ordered is not served again from its cache once the model is out of use. A restart after training a new model restores ranking.
5. Touching file times (`touch`, a copy that does not keep them, a restore that resets them) defeats the check. Files that look young but hold an old model are a breach of what the notice promises, and your breach, not a supported way to extend the span.
6. Erasure. When someone erases their account, the next rebuild leaves them out. Rebuild the files without them and restart the server; until then the server may still hold their profile, but it stops using every file at most `rank.records_days` days after they were built. The notice says exactly that.
