# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- A new mark: a camera on an orange tile, in the app, its icons and the landing page.
- The README opens with the app: a composed hero, a row of screens, a features table and shorter steps. Its test figures come from CI.
- The privacy notice and the account deletion screens say that a large backlog can make erasure take longer than an hour.

### Fixed

- Account purges and cleanup jobs no longer deadlock: every purge takes one shared lock first, and shared tables are locked in one order.
- One erasure run now takes every account that is due, not only the first 200.
- On Windows an upload no longer fails when a temporary file is replaced by one of the same name while its folder is counted.
- The confined media worker may create folders inside its output folder on x86_64 Linux.
- Dependencies with published advisories were updated.

## [0.1.0] - 2026-12-22

The first version: a photo and video social network that you host yourself, made of one Rust server (`snd`) and a web app.

### Added

- Photo posts of one to ten images, vertical reels and stories that expire after 24 hours. Images are re-encoded so that no camera metadata reaches a rendition. Videos are processed by a separate media worker process, with a Landlock and seccomp sandbox on Linux.
- Likes, comments and follows, private accounts with follow requests, blocks and mutes, and search of users by username prefix.
- A home feed with a visible switch between Ranked and Newest first. Ranked scores a post from its own counts and age, and does not use the viewer's past behaviour. An optional learned second stage (`[rank]` in `deploy/config.example.toml`) can order Ranked from models trained on the records the server keeps; it is off by default. Accounts of people under 18 are not offered Ranked.
- Direct chat with end to end encryption through MLS (OpenMLS), one device per browser, group chats, linking a new device by code or QR code, encrypted files in chat, and an optional encrypted chat backup that is off by default.
- Sign up and sign in with a passkey or a password (Argon2id), a recovery kit shown once, step up for sensitive changes, and a minimum age of 16 by default, which the operator can set between 13 and 21.
- Account export as an archive and account deletion with a grace period.
- Moderation: reports, moderator and admin roles, and a hash chained audit log with `snd admin verify-audit`.
- An installable web app (manifest, icons, service worker).
- Deployment files in `deploy/`: configuration example, Caddyfile for the app and media hosts, systemd unit, PostgreSQL settings and roles, backup and restore scripts with their tests, and alert rules.
- An offline evaluation harness (`sn-eval`), a benchmark tool (`sn-bench`) and four fuzz targets.
- A CI workflow for Linux and Windows, wasm tests in Node.js and headless browsers, `cargo deny`, `cargo audit` and a package budget for the server.
- The specification in `docs/spec/`: requirements, design, threat model and decision records.

### Not included

No federation, native mobile app, email, push notifications, advertising or tracking, and no personalised ranking unless an operator enables the optional learned second stage. See `docs/spec/PRD.md`, section 3.
