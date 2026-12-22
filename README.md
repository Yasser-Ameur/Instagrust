# Instagrust

A photo and video network you host yourself: one Rust server, PostgreSQL and a web app, with end to end encrypted chat and a home feed you can switch between Ranked and Newest first.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/home-desktop-dark.webp 1x, docs/media/home-desktop-dark@2x.webp 2x">
  <source media="(prefers-color-scheme: light)" srcset="docs/media/home-desktop-light.webp 1x, docs/media/home-desktop-light@2x.webp 2x">
  <img alt="The home feed on a desktop screen: the Ranked and Newest first switch above a row of stories and a photo post of a bicycle against a pink wall" src="docs/media/home-desktop-dark.webp" width="960">
</picture>

Instagrust is licensed under AGPL-3.0. Version 0.1.0 is its first release. Every person, caption and picture in the screenshots was made up for the demo and is not in this repository.

## Try it

This builds the server and the web app, then starts the repository's demo stack: a fresh database, the `snd` server with chat on, and Caddy serving the web app on one local port.

You need git, Rust (rustup installs the version `rust-toolchain.toml` names), Node 24, PostgreSQL 18, Caddy, FFmpeg with `ffprobe` on your `PATH`, and Python 3. It was run on Windows 11 with Git Bash. It was not tried on macOS or Linux, and the web app was not tried on iOS.

```bash
git clone https://github.com/Yasser-Ameur/Instagrust instagrust
cd instagrust
cargo build --locked -p sn-server
cargo install wasm-bindgen-cli --version 0.2.130 --locked --root .tools
npm --prefix web ci
npm --prefix web run build:wasm
npm --prefix web run build
```

The demo stack needs a PostgreSQL 18 server you can throw away and four roles on it. Make them once, as the superuser, with `psql` on your `PATH`:

```bash
psql "$DEMO_SUPERUSER_URL" \
  -c "CREATE ROLE sn_owner NOLOGIN" \
  -c "CREATE ROLE sn_app NOLOGIN" \
  -c "CREATE ROLE snd_owner_test LOGIN PASSWORD 'snd_test' IN ROLE sn_owner" \
  -c "CREATE ROLE snd_app_test LOGIN PASSWORD 'snd_test' IN ROLE sn_app"
```

Then start it. The script creates the database `sn_demo` and drops it again on `down`.

```bash
export DEMO_SUPERUSER_URL='postgres://postgres:<password>@127.0.0.1:5432/postgres'
export DEMO_PGBIN='<folder that holds psql and pg_dump>'
export DEMO_CADDY='<path to the caddy executable>'
python3 scripts/demo_stack.py up
```

Use `py` where Windows has no `python3`. It prints one line and leaves the stack running:

```
up: http://localhost:5590  snd pid 16888  caddy pid 10136
```

Open that address and sign up with a username, a password, a birth month and year (you must be at least 16 with the default settings, which the operator can set between 13 and 21) and the terms box. The app then shows a recovery kit once and asks you to read four characters back. The new instance is empty. `python3 scripts/demo_stack.py down` stops both processes and drops the database.

To fill it with twelve invented people, with posts, reels and stories, install Playwright for Python and its Chromium (`pip install playwright`, then `python -m playwright install chromium`) and run:

```bash
python3 scripts/seed_demo_content.py --database sn_demo --origin http://localhost:5590 \
  --ffmpeg "<folder that holds ffmpeg>"
```

The seed draws abstract pictures with FFmpeg into `seed-demo-media/`, which you may delete, so your screens will not match the ones here. Its `--media-dir` option takes a folder of your own pictures (a `manifest.json` names each one), and `--chat` then also seeds two chats.

<img alt="Six scenes of one task: the home feed ranked, the switch pressed to Newest first, the chat screen with the notes tray, a friend's note opened, the reply box open on that note, and the reply sent" src="docs/media/walkthrough.gif" width="720">

The walkthrough is six scenes of 3 seconds: switch the feed to Newest first, then answer a friend's note. [`docs/media/capture.py`](docs/media/capture.py) records it, and the screenshots, from a seeded stack.

## What it does

- Photo posts of one to ten images with a caption of up to 2,200 characters, reels of up to 60 seconds, and stories that disappear after 24 hours. Images are re-encoded, and a test checks that camera metadata does not survive.
- Likes, comments, follows, blocks and mutes, private accounts, and search of people by username prefix.
- **Notes**: a text status of up to 60 characters that your mutual followers see for 24 hours. They can like it, or reply, which opens the chat. Notes are not end to end encrypted.
- **Instants**: a photo taken in the app and sent to your mutual followers. Each can open it once within 24 hours, you can unsend it until then, and you keep a private archive of what you sent. Instants are not end to end encrypted, and the app says that people who open one can still capture their screen.
- A home feed with a visible switch between **Ranked** and **Newest first**, and a Reels feed with Ranked and Popular.
- Direct chat with end to end encryption through MLS (OpenMLS, compiled to WebAssembly for the browser), photos, files and voice notes in chat, a new device linked with a code that one browser shows and another scans or pastes, checked by six digits on both screens, and a chat backup that is off until you turn it on.
- Sign up with a password or a passkey, a recovery kit, and a minimum age of 16 by default, which the operator can set between 13 and 21. Settings has screens for downloading your data and for deleting your account.
- Moderation with reports, moderator and admin roles, a statement of reasons for every restriction, evidence holds, and an audit log that is a hash chain.
- An installable web app: it has a manifest and a service worker.

It is not federated, has no native mobile app, sends no email and no push notifications, and carries no advertising or tracking third party.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/chat-phone-dark.webp 1x, docs/media/chat-phone-dark@2x.webp 2x">
  <source media="(prefers-color-scheme: light)" srcset="docs/media/chat-phone-light.webp 1x, docs/media/chat-phone-light@2x.webp 2x">
  <img alt="The chat screen on a phone: a tray of two friends' notes above the Instants entry and two conversations" src="docs/media/chat-phone-dark.webp" width="300">
</picture>

## How the feed order works

The switch sits on the feed, above the posts, and not in a settings page.

**Ranked** scores a post as `(likes + 2 * comments + 5 * completions + 1) / (age_hours + 2) ^ 1.5` ([`crates/sn-feed/src/score.rs`](crates/sn-feed/src/score.rs)). By default the viewer is not an input: the score uses the post's own counts and age. An operator can switch on a learned second stage that orders Ranked from models trained on the records the server keeps. It is off in the example configuration (`[rank] enabled = false`), and the privacy notice says so when it is on. **Newest first** lists posts from newest to oldest and keeps hourly counts with no account id ([`crates/sn-events/tests/totals.rs`](crates/sn-events/tests/totals.rs), `non_profiled_pages_leave_counts_only`).

Accounts of people under 18 are not offered Ranked ([`crates/sn-api/tests/minor_defaults.rs`](crates/sn-api/tests/minor_defaults.rs), `a_minor_is_refused_the_ranked_modes`).

## Chat and keys

The threat model says what chat protects: messages and files in chats are encrypted on the device with MLS, and the server stores and forwards them encrypted ([`docs/spec/THREAT-MODEL.md`](docs/spec/THREAT-MODEL.md)). That holds while the app code the server sends your browser is the code published here. Public posts, profiles, stories, reels, notes and Instants are hosted content and are not encrypted this way. The server can see who talks to whom, when and how much.

A member removed from a group cannot read later messages ([`crates/sn-mls/tests/adversarial.rs`](crates/sn-mls/tests/adversarial.rs), `removed_member_cannot_decrypt_later_epochs`). That tests the MLS library. The web app has no screen to create a group.

## Run it for real

`snd` is one binary. `snd --help` prints every command; these are the ones an operator types:

| Command | What it does |
|---|---|
| `snd admin bootstrap --database <name> --owner-password-file <file> --app-password-file <file>` | Creates the database and its two roles, reading the superuser URL from `SND_SUPERUSER_URL` or `--superuser-url-file`. |
| `snd migrate --config <path>` | Applies the SQL migrations, then exits. |
| `snd serve --config <path>` | Serves the API, the WebSocket and the job runner. |
| `snd admin create-invites --config <path> --count <n>` | Makes invite codes for a server that signs up by invitation. |
| `snd admin grant-role --config <path> --username <name> --role moderator` | Gives a user the moderator or admin role. |
| `snd admin verify-audit --config <path>` | Checks the audit log chain. |
| `snd admin accept-audit-log --config <path> --by <name>` | Anchors an audit log that verifies but has no anchor, after a restore ([`docs/runbook.md`](docs/runbook.md)). |

The other commands, `media-worker`, `confine` and `confine-probe`, are started by the server itself or by the deployment scripts.

[`deploy/config.example.toml`](deploy/config.example.toml) is the production configuration. It sets `signup_mode = "invite"`, and its `[operator]` section holds who runs the instance: the privacy notice, the terms, the imprint and the contact page read it from there, and a production node refuses to start without the required keys. The same file sets the limits, among them 30 MiB per image, 512 MiB per video and 60 seconds per video. [`deploy/`](deploy) also holds the Caddyfile, a systemd unit, PostgreSQL settings, backup and restore scripts and alert rules, and [`docs/runbook.md`](docs/runbook.md) walks through a first deployment on Debian or Ubuntu.

Nothing in `deploy/` has run on Linux or on a server yet. The runbook's checklist lists what is still to be ticked.

## Status

Run on one Windows 11 machine for this page, from a fresh clone of this repository:

- The commands under Try it. The stack came up, sign up reached the recovery kit, and the seed made 46 posts and reels for 12 people.
- The whole Rust suite, against a throwaway PostgreSQL 18: 2,096 tests passed, none failed, and 44 are ignored by design. `cargo clippy` with warnings as errors is clean, for Windows and for the Linux target.
- The whole web suite: 387 files, 3,382 tests passed and 2 skipped. The deployment scripts' own tests pass too.

Not run: anything on Linux or macOS, the app in Safari, Firefox or on iOS, passkey sign up in a browser, a deployment, the install prompt, the WebAssembly tests in a browser, the fuzz targets, `cargo deny` and `cargo audit`. The CI workflow has not run yet. No performance number is published: [`docs/spec/PERFORMANCE.md`](docs/spec/PERFORMANCE.md) holds targets, and `bench/results/` holds the runs so far with their own notes.

## Develop

[`CONTRIBUTING.md`](CONTRIBUTING.md) lists the build, the checks and the rules for a change. A security report goes through the process in [`SECURITY.md`](SECURITY.md), and [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) applies to everyone. The specification is in [`docs/spec/`](docs/spec): [requirements](docs/spec/PRD.md), [design](docs/spec/DESIGN.md), [threat model](docs/spec/THREAT-MODEL.md) and [decisions](docs/spec/DECISIONS.md). The code is the truth where they differ. [`DESIGN.md`](DESIGN.md) is the visual identity and [`site/`](site/index.html) is the landing page. Changes are listed in [`CHANGELOG.md`](CHANGELOG.md).

## License

AGPL-3.0, see [`LICENSE`](LICENSE). Third party notices are in [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md).
