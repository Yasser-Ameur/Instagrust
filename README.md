<div align="center">

<img src="web/static/icon.svg" width="112" alt="The Instagrust mark: a white camera outline on an orange tile">

# Instagrust

**A photo and video network you host yourself, written in Rust.**<br>
Posts, Reels, stories, notes and encrypted chat, with a feed whose order you choose.

[![CI](https://img.shields.io/github/actions/workflow/status/Yasser-Ameur/Instagrust/ci.yml?branch=main&label=CI&style=flat-square)](https://github.com/Yasser-Ameur/Instagrust/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Yasser-Ameur/Instagrust?label=release&style=flat-square&color=f74c00)](https://github.com/Yasser-Ameur/Instagrust/releases)
[![License](https://img.shields.io/github/license/Yasser-Ameur/Instagrust?style=flat-square&color=555555)](LICENSE)

[Screens](#screens) · [Features](#features) · [Try it](#try-it) · [How it works](#how-it-works) · [Host it](#host-it) · [Status](#status) · [Contributing](#contributing)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/hero-dark.webp 1x, docs/media/hero-dark@2x.webp 2x">
  <source media="(prefers-color-scheme: light)" srcset="docs/media/hero-light.webp 1x, docs/media/hero-light@2x.webp 2x">
  <img alt="Instagrust on a desktop and two phones: the home feed with its Ranked and Newest first switch, a reel of a sunset, and the chat inbox with friends' notes" src="docs/media/hero-dark.webp" width="960">
</picture>

</div>

> [!NOTE]
> Version 0.1.0 is young: nobody has run it on a public server yet. [Status](#status) says exactly what has been tested and what has not.

## Screens

<table>
<tr>
<td width="25%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/phone-home-dark.webp"><source media="(prefers-color-scheme: light)" srcset="docs/media/phone-home-light.webp"><img alt="The home feed: a row of stories above a photo of a bicycle against a pink wall" src="docs/media/phone-home-dark.webp" width="100%"></picture></td>
<td width="25%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/phone-reels-dark.webp"><source media="(prefers-color-scheme: light)" srcset="docs/media/phone-reels-light.webp"><img alt="A reel filling the screen, with like, comment and share at its side" src="docs/media/phone-reels-dark.webp" width="100%"></picture></td>
<td width="25%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/phone-chat-dark.webp"><source media="(prefers-color-scheme: light)" srcset="docs/media/phone-chat-light.webp"><img alt="The chat inbox: notes from two friends, the Instants row and two conversations" src="docs/media/phone-chat-dark.webp" width="100%"></picture></td>
<td width="25%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/phone-profile-dark.webp"><source media="(prefers-color-scheme: light)" srcset="docs/media/phone-profile-light.webp"><img alt="A profile: picture, counts, a short bio and a grid of photos" src="docs/media/phone-profile-dark.webp" width="100%"></picture></td>
</tr>
<tr>
<td align="center"><b>Home</b><br>Ranked or newest first</td>
<td align="center"><b>Reels</b><br>Up to 60 seconds</td>
<td align="center"><b>Chat</b><br>End to end encrypted</td>
<td align="center"><b>Profile</b><br>Public or private</td>
</tr>
</table>

<div align="center">
<img alt="Six scenes of one task: the home feed ranked, the switch pressed to Newest first, the chat screen with the notes tray, a friend's note opened, the reply box open on that note, and the reply sent" src="docs/media/walkthrough.gif" width="820">
<br><sub>Switch the feed to Newest first, then answer a friend's note.</sub>
</div>

<sub>Every screen is a capture of the app. The people, captions and pictures in it are invented, and the pictures are AI generated.</sub>

## Features

| You get | What it does |
|---|---|
| **Posts, Reels and stories** | One to ten photos in a post, reels of up to 60 seconds by default, stories that disappear after 24 hours. Photos are re-encoded, so camera metadata such as location is removed. |
| **A feed you control** | One switch above the posts: Ranked or Newest first. The [ranking formula](#the-feed) is published, and under 18s are not offered Ranked. |
| **Encrypted chat** | Direct and group chats with photos, files and voice notes, encrypted on the device with [MLS](https://www.rfc-editor.org/rfc/rfc9420.html). Link a second device with a code, and turn on an encrypted backup if you want one. |
| **Notes** | A status of up to 60 characters that mutual followers see for 24 hours. A reply opens the chat. |
| **Instants** | A photo taken in the app that each mutual follower can open once within 24 hours. |
| **Accounts and privacy** | Sign up with a password or a passkey. Private accounts, blocks and mutes, a download of your data, and account deletion. |
| **Moderation** | Reports, moderator and admin roles, a stated reason for every restriction, and an audit log that shows tampering. |
| **Installs like an app** | A web app with a manifest and a service worker. No app store. |

Notes and Instants are not end to end encrypted, and neither are posts, stories or profiles.

Instagrust has no advertising and no third party tracking. It is not federated, and it has no native mobile app, email or push notifications.

## Try it

You need git, Rust, Node 24, PostgreSQL 18, Caddy, FFmpeg with `ffprobe` on your `PATH`, and Python 3. These steps were run on Windows 11 with Git Bash.

**1. Build the server and the web app**

```bash
git clone https://github.com/Yasser-Ameur/Instagrust instagrust
cd instagrust
cargo build --locked -p sn-server
cargo install wasm-bindgen-cli --version 0.2.130 --locked --root .tools
npm --prefix web ci
npm --prefix web run build:wasm
npm --prefix web run build
```

**2. Point it at a PostgreSQL 18 server you can throw away**

```bash
export DEMO_SUPERUSER_URL='postgres://postgres:<password>@127.0.0.1:5432/postgres'
export DEMO_PGBIN='<folder that holds psql and pg_dump>'
export DEMO_CADDY='<path to the caddy executable>'
```

Create the demo's four roles once:

```bash
"$DEMO_PGBIN/psql" "$DEMO_SUPERUSER_URL" \
  -c "CREATE ROLE sn_owner NOLOGIN" \
  -c "CREATE ROLE sn_app NOLOGIN" \
  -c "CREATE ROLE snd_owner_test LOGIN PASSWORD 'snd_test' IN ROLE sn_owner" \
  -c "CREATE ROLE snd_app_test LOGIN PASSWORD 'snd_test' IN ROLE sn_app"
```

**3. Start it**

```bash
python3 scripts/demo_stack.py up
```

Use `py` where Windows has no `python3`. When it prints `up: http://localhost:5590`, open that address and sign up. `python3 scripts/demo_stack.py down` stops everything and drops the demo database.

<details>
<summary><b>Fill it with twelve invented people</b></summary>

<br>

A new instance is empty. This adds people, posts, reels and stories. It needs FFmpeg 7.1 or newer, and Playwright for Python with its Chromium:

```bash
pip install playwright
python -m playwright install chromium
python3 scripts/seed_demo_content.py --database sn_demo --origin http://localhost:5590 \
  --ffmpeg "<folder that holds ffmpeg>"
```

The seed draws abstract pictures into `seed-demo-media/`, so your screens will not match the ones here. `--media-dir` takes a folder of your own pictures with a `manifest.json` that names each one, and `--chat` then seeds two chats as well.

[`docs/media/capture.py`](docs/media/capture.py) takes the screenshots and the walkthrough from a seeded stack, and [`docs/media/make_readme_art.py`](docs/media/make_readme_art.py) puts them in their frames.

</details>

## How it works

One Rust binary, `snd`, serves the API, live updates and background jobs. PostgreSQL holds the data, media sits on disk, and there is no Redis, message queue or object store to run.

```mermaid
flowchart LR
    app["Web app<br/>SvelteKit, MLS in WebAssembly"] -->|HTTPS and WebSocket| caddy["Caddy"]
    caddy -->|API| snd["snd<br/>one Rust binary"]
    caddy -->|photos and videos| disk[("Media on disk")]
    snd --> pg[("PostgreSQL 18")]
    snd --> disk
    snd -->|each upload| worker["Media worker<br/>sandboxed on Linux"]
```

### The feed

Ranked scores recent posts, the last 72 hours by default, with one formula for every viewer ([`score.rs`](crates/sn-feed/src/score.rs)). Older posts follow newest first.

```
score = (likes + 2 × comments + 5 × completions + 1) / (age in hours + 2) ^ 1.5
```

Ranked is the default for adults, and it keeps a record of what it showed you and what you did with it. Newest first keeps only [hourly counts with no account id](crates/sn-events/tests/totals.rs).

An operator can turn on a learned second stage, trained on those records. It is off in the example configuration, and the privacy notice says so when it is on.

### Chat and keys

Messages and files are encrypted on the device with MLS, through [OpenMLS](https://github.com/openmls/openmls) compiled to WebAssembly. The server stores and forwards them encrypted. Three limits matter:

- The server sees who talks to whom, when and how much.
- The protection holds while the app code your server sends is the code published here.
- The app trusts a contact's key the first time it sees it. Compare security codes with that person to rule out a server that swapped it.

Nobody outside the project has audited the encryption. The [threat model](docs/spec/THREAT-MODEL.md) lists what is protected, what is not, and why. If you lose every device, your chat history is gone unless you turned on the encrypted backup and still have your recovery kit.

## Host it

[`docs/runbook.md`](docs/runbook.md) walks through a first deployment on Debian or Ubuntu, and [`deploy/`](deploy) holds the Caddyfile, a systemd unit, PostgreSQL settings, backup and restore scripts, and alert rules. Start from [`deploy/config.example.toml`](deploy/config.example.toml): sign up is by invitation there, and the server refuses to start in production until you say who operates it.

<details>
<summary><b>Operator commands</b></summary>

<br>

| Command | What it does |
|---|---|
| `snd admin bootstrap --database <name> --owner-password-file <file> --app-password-file <file>` | Creates the database and its roles, reading the superuser URL from `SND_SUPERUSER_URL` or `--superuser-url-file`. |
| `snd migrate --config <path>` | Applies the SQL migrations, then exits. |
| `snd serve --config <path>` | Serves the API, the WebSocket and the job runner. |
| `snd admin create-invites --config <path> --count <n>` | Makes invite codes for a server that signs up by invitation. |
| `snd admin grant-role --config <path> --username <name> --role moderator` | Gives a user the moderator or admin role. |
| `snd admin verify-audit --config <path>` | Checks the audit log chain. |
| `snd admin accept-audit-log --config <path> --by <name>` | Anchors an audit log that verifies but has no anchor, after a restore. |

Running `snd` with no arguments prints the full usage, including the sandbox modes the server starts itself.

</details>

## Status

| Tested | Not tested yet |
|---|---|
| 2,145 Rust tests on Linux against PostgreSQL 18, and the tests that need no database on Windows | A deployment on a real server |
| 3,383 web tests, and the encryption module in Chrome and Firefox | The app on a real phone, or in Safari, Firefox or on iOS |
| Dependency advisories and licences, and a short fuzz run of four targets | Passkey sign up in a browser, and the install prompt |
| The demo above, by hand, on Windows 11 | The demo on Linux and macOS |

The counts are from [this CI run](https://github.com/Yasser-Ameur/Instagrust/actions/runs/51487786693); [`docs/ci.md`](docs/ci.md) says what each job proves. No speed figures are published yet: [`PERFORMANCE.md`](docs/spec/PERFORMANCE.md) holds targets, not results.

## Contributing

[`CONTRIBUTING.md`](CONTRIBUTING.md) has the build, the checks and the rules for a change. Please report a vulnerability through [`SECURITY.md`](SECURITY.md), not a public issue.

The design is written down: [requirements](docs/spec/PRD.md), [architecture](docs/spec/DESIGN.md), [threat model](docs/spec/THREAT-MODEL.md), [decisions](docs/spec/DECISIONS.md) and the [visual identity](DESIGN.md). Changes are in the [changelog](CHANGELOG.md).

## License

[AGPL-3.0](LICENSE). If you run a changed version for other people, you must offer them its source. Third party notices are in [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md).

Instagrust is an independent project. It is not affiliated with, endorsed by or connected to Instagram or Meta.
