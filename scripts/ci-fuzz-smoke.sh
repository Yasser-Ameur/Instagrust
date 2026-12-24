#!/usr/bin/env bash
# Builds every fuzz target and runs each one for a short fixed time, so a target that no longer
# builds or crashes at once fails the push. The long search is .github/workflows/fuzz.yml.
#
#   scripts/ci-fuzz-smoke.sh [seconds per target, default 30]
#
# Needs a nightly toolchain and cargo-fuzz. Exit codes: 0 every target ran clean, 1 a target
# crashed or did not build, 2 bad usage or the target list does not match the files.
set -euo pipefail

seconds=${1:-30}
case "$seconds" in
    '' | *[!0-9]*) echo "usage: $0 [seconds per target]" >&2; exit 2 ;;
esac

cd "$(git rev-parse --show-toplevel)/fuzz"

# The lock file must already hold the whole tree: a changed manifest would otherwise be resolved
# silently and the run would test other versions than the ones committed.
cargo +nightly metadata --locked --format-version 1 > /dev/null

# THREAT-MODEL section 9 names four targets; a file nobody lists, or a list without its file,
# is a mistake the smoke run must not hide.
listed=$(cargo +nightly fuzz list | sort)
files=$(find fuzz_targets -maxdepth 1 -name '*.rs' -exec basename {} .rs \; | sort)
if [ -z "$listed" ] || [ "$listed" != "$files" ]; then
    echo "cargo fuzz list and fuzz/fuzz_targets disagree:" >&2
    printf 'listed:\n%s\nfiles:\n%s\n' "$listed" "$files" >&2
    exit 2
fi

# cargo-fuzz defaults to the target it was itself built for, and a prebuilt cargo-fuzz is a musl
# binary whose target the sanitizers cannot use. Build for the nightly compiler's own host.
host=$(rustc +nightly -vV | sed -n 's/^host: //p')

cargo +nightly fuzz build --target "$host"

for target in $listed; do
    echo "== $target for ${seconds}s"
    cargo +nightly fuzz run --target "$host" "$target" -- "-max_total_time=$seconds" -rss_limit_mb=2048
done
echo "fuzz smoke passed for $(printf '%s\n' "$listed" | wc -l | tr -d ' ') targets"
