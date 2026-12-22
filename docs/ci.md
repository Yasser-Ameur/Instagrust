# Continuous integration

Two workflows live in `.github/workflows/`. `ci.yml` runs on every push to main, every pull request and by hand. `fuzz.yml` runs the long fuzz search every Monday and by hand. Both hold `contents: read` and nothing else, use no secret, and pin every action to a full commit SHA with its version in a comment. cargo-deny (0.22.3), cargo-audit (0.22.2) and cargo-fuzz (0.13.2) are installed at a fixed version; the nightly toolchain for fuzzing floats.

A newer push on the same ref cancels the older `ci.yml` run, except for a run started by hand.

## What each job proves

| Job | Proves | Same thing locally |
| --- | --- | --- |
| `rust-linux` | Formatting, clippy with warnings denied, the server crate checks for the Linux target alone, and the whole test suite passes on Linux against a real PostgreSQL 18 and ffmpeg, with a skipped database or ffmpeg test counted as a failure (`SN_REQUIRE_DB=1`, `SN_REQUIRE_FFMPEG=1`). | `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo check --locked -p sn-server --target x86_64-unknown-linux-gnu`, `cargo test --locked --workspace --no-fail-fast` with `SN_TEST_DATABASE_URL`, `SN_REQUIRE_DB` and `SN_REQUIRE_FFMPEG` set. |
| `rust-windows` | The workspace lints and tests on Windows, without a database. Every test binary runs (`--no-fail-fast`). | The same clippy and test commands on Windows. |
| `rust-wasm` | `sn-mls` lints for wasm32 and its wasm tests pass in Node.js, headless Chrome and headless Firefox. | `cargo test --locked -p sn-mls --target wasm32-unknown-unknown`, with the wasm-bindgen tools in `.tools/bin` and the runner variable set. |
| `wasm-module` | The real `sn-mls` module builds in release and binds for the web, and the two output files are not empty. The job hands the folder to `web`. | `npm --prefix web run build:wasm`. |
| `web` | The web app type checks, lints, builds, passes its tests on the real wasm module, passes the checks on the real build folder, and has no known vulnerability in its production dependencies. | `npm --prefix web ci`, then `run check`, `run lint`, `run build`, `test -- --run`, `audit --omit=dev`. |
| `deny` | `cargo deny check`: no banned crate, only licences compatible with AGPL-3.0, only crates.io sources, no wildcard version, no advisory, unmaintained or unsound crate, no yanked release (`deny.toml`). | Install cargo-deny, then `cargo deny --locked check`. |
| `audit` | `Cargo.lock`, `fuzz/Cargo.lock`, the two spike lockfiles and the count script fixture's lockfile have no entry in the RustSec database. | Install cargo-audit, then `cargo audit --file <lockfile>` for each. |
| `deploy-scripts` | The scripts of `deploy/` behave as their tests say against stand-in binaries. | `bash deploy/tests/run-all.sh`. |
| `policy` | The product name appears only where ADR-1 allows, every import and include names its file with the right case, the package counter agrees with `cargo tree`, and `sn-server` stays within 300 packages. | `bash scripts/check-product-name.sh`, `node scripts/ci-check-case.mjs`, `node --test scripts/count-crates.test.mjs`, `cargo metadata --format-version 1 \| node scripts/count-crates.mjs sn-server`. |
| `fuzz-smoke` | The four fuzz targets build on nightly, the target list matches the files, `fuzz/Cargo.lock` is current, and each target survives 30 seconds. | `bash scripts/ci-fuzz-smoke.sh 30` with nightly and cargo-fuzz installed. |
| `soak-linux` | The follower cache soak of DESIGN 4.7.1 plateaus. Started by hand only. | `cargo test --release --locked -p sn-server --test soak -- --ignored --nocapture`. |

The ten minute fuzz search of `fuzz.yml` runs the same four targets with libFuzzer for much longer and keeps a crashing input as an artifact.

## Scripts

- `scripts/ci-check-case.mjs` reads the tracked files with `git ls-files` and fails when a relative, `#lib/` or `$lib/` import in `web/`, or an `include_str!`, `include_bytes!`, `include!` or `#[path]` in Rust, spells a file or folder with other case than the real name, or when two tracked paths differ only in case. Windows and macOS accept such a name, the Linux runner does not.
- `scripts/ci-fuzz-smoke.sh` is the fuzz smoke run, with the checks above.

## Run by hand

- `scripts/check-headers.sh` checks the response headers of a running deployment with curl. It needs a live app host and media host, so CI does not run it. `deploy/tests/test-headers.sh` runs it against a local Caddy when `caddy` is installed and prints SKIPPED otherwise, which is what the runner does.
- `scripts/demo_stack.py` and `scripts/demo_flow.py` start a local stack with a throwaway database and drive it in Chromium. They need PostgreSQL, Caddy, a built `snd` and Playwright, so CI does not run them.

## History

The Linux jobs first ran on GitHub, not on the machine the code was written on. The most likely first failures were the Landlock and seccomp sandbox tests of `sn-media` (they depend on the runner's kernel), the video tests (they use the ffmpeg of Ubuntu 24.04, version 6.1), and a `cargo deny` or `cargo audit` verdict that moves with the advisory database. Treat a red run on one of these as information about the runner first.
