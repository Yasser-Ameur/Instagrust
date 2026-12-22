# Contributing

Thank you for helping. This page tells you how to build the project, which checks a change has to pass and how to write it up.

## Licence

The project is licensed under AGPL-3.0-only. By sending a contribution you agree that it is licensed under the same terms: what comes in is what goes out, and there is no separate contributor agreement. Do not send code you cannot license that way.

## Build

You need the Rust toolchain named in `rust-toolchain.toml` (rustup installs it on the first cargo call, with the `wasm32-unknown-unknown` target), Node 24, PostgreSQL 18 and FFmpeg with `ffprobe` on `PATH`.

```bash
cargo build --locked --workspace
npm --prefix web ci
cargo install wasm-bindgen-cli --version 0.2.130 --locked --root .tools   # once
npm --prefix web run build:wasm
npm --prefix web run build
```

The database tests need a PostgreSQL 18 server and a superuser URL. Export it, and make a skipped test count as a failure so that a green run means what it says:

```bash
export SN_TEST_DATABASE_URL='postgres://<superuser>:<password>@127.0.0.1:5432/postgres'
export SN_REQUIRE_DB=1 SN_REQUIRE_FFMPEG=1
```

The tests create and drop their own databases and roles. Point them at a throwaway server, never at one that holds data you care about.

## The checks

A change is ready when all of these pass on the final tree. CI runs the same commands.

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --no-fail-fast
bash scripts/check-product-name.sh
cargo metadata --locked --format-version 1 | node scripts/count-crates.mjs sn-server
```

If you touched `web/`:

```bash
npm --prefix web ci
npm --prefix web run check
npm --prefix web run lint
npm --prefix web run build
npm --prefix web test -- --run
npm --prefix web audit --omit=dev
```

If you touched code behind `cfg(unix)` or `cfg(target_os = "linux")`, also run `cargo check --locked -p sn-server --target x86_64-unknown-linux-gnu`. If you touched `deploy/`, run `bash deploy/tests/run-all.sh`. The fuzz targets in `fuzz/` run in CI on a nightly toolchain with cargo-fuzz.

## Tests first

Write the test that fails for the right reason, see it fail, then write the fix. A bug fix comes with the test that would have caught it. A behaviour change is written into the relevant document under `docs/spec/` in the same pull request: the requirement in `PRD.md`, the design in `DESIGN.md`, the threat in `THREAT-MODEL.md`, and a numbered entry at the end of `DECISIONS.md` for a decision someone may later question.

## Dependency budget

The server binary may pull in at most 300 packages outside the workspace. The last command in the list above counts them and fails above the limit. Before you add a dependency, check whether the standard library or a crate that is already in `Cargo.lock` does the job. `cargo deny check` (see `deny.toml`) must pass: it enforces the allowed licences, the banned crates and the advisory database.

## The product name check

The product name is set once, in `product.toml`. It may appear in that file, in `README.md`, `DESIGN.md`, the `docs/` folder and the `site/` folder, and nowhere else: not in code, tests, migrations, crate names or the repository root files. `scripts/check-product-name.sh` fails otherwise, so run it before you push. Anything the code needs to print comes from the configuration.

## Commits and pull requests

Use [Conventional Commits](https://www.conventionalcommits.org/): `feat(scope): ...`, `fix(scope): ...`, `test(scope): ...`, `docs: ...`, `refactor`, `chore`, `ci`. The scope is the crate or area, for example `sn-media` or `web`. Keep one concern in each commit, and keep the subject under about 72 characters in the imperative.

Keep a pull request to one purpose. Say what changed and why, and how you checked it. The pull request template asks for the same things.

Write prose, in code comments and documents, in plain sentences and without dashes as punctuation. Say what the code does, not how the change came about.

## Security issues

Do not file them as issues. See [`SECURITY.md`](SECURITY.md).

## Conduct

Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).
