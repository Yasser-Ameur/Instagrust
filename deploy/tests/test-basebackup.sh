#!/usr/bin/env bash
# snd-basebackup: the marker is written last and names the start segment (read by snd-backup-prune);
# a failed run leaves no object and no marker.
. "$(dirname "$0")/lib.sh"
BB="$BACKUP_DIR/snd-basebackup"

echo "-- a good run"
sandbox
export FAKE_PSQL_STARTSEG=000000010000000000000042
bash "$BB" > "$T/out" 2> "$T/err"; rc=$?
expect_eq "exit 0" "$rc" 0
ok_file=$(ls "$BASE"/*.ok 2>/dev/null | head -n 1)
expect_eq "one object and one marker" "$(ls "$BASE" | wc -l | tr -d ' ')" 2
if [ -n "$ok_file" ]; then
    expect_eq "the marker names the start segment" "$(cat "$ok_file")" "start_segment=000000010000000000000042"
else
    fail "no marker was written"
fi
expect_eq "the object starts with the age header" "$(head -n 1 "$BASE"/*.tar.gz.age)" "STAND-IN-AGE-V1"
cleanup_sandbox

echo "-- pg_basebackup fails"
sandbox
export FAKE_PGBB_FAIL=1
bash "$BB" > "$T/out" 2> "$T/err"; rc=$?
expect_nonzero "exit non zero" "$rc"
expect_eq "no object and no marker are left" "$(ls "$BASE" | wc -l | tr -d ' ')" 0
cleanup_sandbox

echo "-- the start segment cannot be read: no marker"
sandbox
export FAKE_PSQL_STARTSEG=""
bash "$BB" > "$T/out" 2> "$T/err"; rc=$?
expect_nonzero "exit non zero when the start segment is unknown" "$rc"
expect_eq "no marker" "$(ls "$BASE"/*.ok 2>/dev/null | wc -l | tr -d ' ')" 0
cleanup_sandbox

finish
