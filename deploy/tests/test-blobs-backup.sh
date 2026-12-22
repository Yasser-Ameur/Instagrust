#!/usr/bin/env bash
# snd-blobs-backup: before the first start there is no blobs folder, and the unit must not fail
# (that would trip the alert SndBackupUnitFailed on a healthy machine).
. "$(dirname "$0")/lib.sh"
BLOBS="$BACKUP_DIR/snd-blobs-backup"

echo "-- no blobs folder yet"
sandbox
export FAKE_LOG="$T/fake.log"; : > "$FAKE_LOG"
bash "$BLOBS" > "$T/out" 2> "$T/err"; rc=$?
expect_eq "exit 0" "$rc" 0
expect_eq "restic was not called" "$(grep -c '^restic' "$FAKE_LOG")" 0
expect_eq "the output says why" "$(grep -c 'no blobs folder' "$T/out")" 1
cleanup_sandbox

echo "-- a blobs folder"
sandbox
export FAKE_LOG="$T/fake.log"; : > "$FAKE_LOG"
mkdir -p "$T/storage/blobs"; printf 'a' > "$T/storage/audit_anchor.json"
bash "$BLOBS" > "$T/out" 2> "$T/err"; rc=$?
expect_eq "exit 0" "$rc" 0
expect_eq "restic backup names the blobs folder and the anchor" "$(grep -c "^restic backup .*storage/blobs.*audit_anchor.json" "$FAKE_LOG")" 1
expect_eq "restic backup leaves out the private blobs of Instants" "$(grep -c "^restic backup .*--exclude \*\.priv" "$FAKE_LOG")" 1
expect_eq "restic backup leaves out the export archives" "$(grep -c "^restic backup .*--exclude \*\.tar" "$FAKE_LOG")" 1
expect_eq "restic forget keeps 7 days and prunes" "$(grep -c '^restic forget .*--keep-within 7d .*--prune' "$FAKE_LOG")" 1
expect_eq "restic forget prunes with no unused space allowed" "$(grep -c '^restic forget .*--max-unused 0' "$FAKE_LOG")" 1
cleanup_sandbox

finish
