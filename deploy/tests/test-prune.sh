#!/usr/bin/env bash
# snd-backup-prune: never deletes the newest base backup that has its marker, nor any WAL at or
# after that backup's start segment, whatever their age.
. "$(dirname "$0")/lib.sh"
PRUNE="$BACKUP_DIR/snd-backup-prune"

run_prune() { bash "$PRUNE" > "$T/out" 2> "$T/err"; echo $?; }

S=000000010000000000000010 # start segment of the newest good base backup in the cases below

echo "-- the case: bases 35 and 33 days old, WAL 32 days old"
sandbox
put_base 20260101T000000Z 35 000000010000000000000008
put_base 20260103T000000Z 33 "$S"
put_wal 000000010000000000000010 32
put_wal 000000010000000000000011 32
rc=$(run_prune)
expect_eq "the day limit case: prune exits 0" "$rc" 0
expect_exists "the 33 day base backup survives" "$BASE/20260103T000000Z.tar.gz.age"
expect_exists "its marker survives" "$BASE/20260103T000000Z.ok"
expect_exists "the WAL of its start segment survives" "$WAL/000000010000000000000010.gz.age"
expect_exists "the WAL after its start segment survives" "$WAL/000000010000000000000011.gz.age"
expect_missing "the 35 day base backup goes (a newer good one exists)" "$BASE/20260101T000000Z.tar.gz.age"
cleanup_sandbox

echo "-- no base backup has its marker: nothing is deleted, exit non zero"
sandbox
put_failed_base 20260101T000000Z 40
put_wal 000000010000000000000001 40
rc=$(run_prune)
expect_nonzero "prune refuses when no completed base backup exists" "$rc"
expect_exists "the unfinished base object stays" "$BASE/20260101T000000Z.tar.gz.age"
expect_exists "the old WAL stays" "$WAL/000000010000000000000001.gz.age"
cleanup_sandbox

echo "-- a newer failed base backup beside an older good one"
sandbox
put_base 20260101T000000Z 35 "$S"
put_failed_base 20260105T000000Z 2
put_wal 000000010000000000000010 33
rc=$(run_prune)
expect_eq "prune exits 0" "$rc" 0
expect_exists "the good base backup survives although it is old" "$BASE/20260101T000000Z.tar.gz.age"
expect_exists "its marker survives" "$BASE/20260101T000000Z.ok"
expect_exists "the newer failed object is not what protects: it stays, it is young" "$BASE/20260105T000000Z.tar.gz.age"
expect_exists "the WAL from the good backup's start survives" "$WAL/000000010000000000000010.gz.age"
cleanup_sandbox

echo "-- the normal case still prunes"
sandbox
put_base 20260101T000000Z 45 000000010000000000000002
put_base 20260120T000000Z 20 000000010000000000000040
put_base 20260130T000000Z 2 "$S"
put_wal 000000010000000000000001 45
put_wal 000000010000000000000003 40
put_wal 000000010000000000000041 20
put_wal 000000010000000000000010 33
put_wal 000000010000000000000012 2
rc=$(run_prune)
expect_eq "prune exits 0" "$rc" 0
expect_missing "the 45 day base backup is deleted" "$BASE/20260101T000000Z.tar.gz.age"
expect_missing "its marker is deleted" "$BASE/20260101T000000Z.ok"
expect_exists "the 20 day base backup is kept" "$BASE/20260120T000000Z.tar.gz.age"
expect_exists "the newest base backup is kept" "$BASE/20260130T000000Z.tar.gz.age"
expect_missing "WAL older than 31 days and before the newest start segment is deleted" "$WAL/000000010000000000000001.gz.age"
expect_missing "another such WAL is deleted" "$WAL/000000010000000000000003.gz.age"
expect_exists "WAL older than 31 days but at the newest start segment is kept" "$WAL/000000010000000000000010.gz.age"
expect_exists "young WAL is kept" "$WAL/000000010000000000000012.gz.age"
expect_exists "WAL of 20 days is kept" "$WAL/000000010000000000000041.gz.age"
cleanup_sandbox

echo "-- a marker without a start segment (written by an older snd-basebackup): no WAL is deleted"
sandbox
put_base 20260130T000000Z 2 plain
put_wal 000000010000000000000001 45
rc=$(run_prune)
expect_eq "prune exits 0" "$rc" 0
expect_exists "old WAL stays when the start segment is unknown" "$WAL/000000010000000000000001.gz.age"
cleanup_sandbox

echo "-- a failing listing deletes nothing"
sandbox
put_base 20260101T000000Z 45 "$S"
put_wal 000000010000000000000001 45
export FAKE_RCLONE_FAIL="lsf=1"
rc=$(run_prune)
unset FAKE_RCLONE_FAIL
expect_nonzero "prune fails when it cannot list" "$rc"
expect_exists "nothing was deleted" "$BASE/20260101T000000Z.tar.gz.age"
cleanup_sandbox

finish
