#!/usr/bin/env bash
# Runs every deploy/tests/test-*.sh and exits non zero when any of them failed.
#   bash deploy/tests/run-all.sh
set -u
here=$(cd "$(dirname "$0")" && pwd)
bad=0
for t in "$here"/test-*.sh; do
    echo "== $(basename "$t")"
    bash "$t" || bad=$((bad + 1))
done
if [ "$bad" -ne 0 ]; then
    echo "$bad test file(s) failed" >&2
    exit 1
fi
echo "all test files passed"
