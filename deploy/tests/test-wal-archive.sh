#!/usr/bin/env bash
# snd-wal-archive, the archive_command: a segment already off site with identical content is a
# success (PostgreSQL may call archive_command again after a crash between the upload and its own
# record), a segment with other content is refused, and nothing is ever replaced.
. "$(dirname "$0")/lib.sh"
ARCHIVE="$BACKUP_DIR/snd-wal-archive"
SEG=000000010000000000000011

run_archive() { # run_archive <path> <name>
    bash "$ARCHIVE" "$1" "$2" > "$T/out" 2> "$T/err"
    echo $?
}
setup() {
    sandbox
    mkdir -p "$T/pg_wal"
    printf 'the contents of the segment' > "$T/pg_wal/$SEG"
    printf 'other contents' > "$T/pg_wal/other"
}
sum() { sha256sum "$1" | cut -d' ' -f1; }

echo "-- a first archive"
setup
rc=$(run_archive "$T/pg_wal/$SEG" "$SEG")
expect_eq "exit 0" "$rc" 0
expect_exists "the encrypted object is stored" "$WAL/$SEG.gz.age"
expect_exists "the hash of the plaintext is stored beside it" "$WAL/$SEG.sha256"
expect_eq "the hash is the SHA-256 of the segment" "$(cat "$WAL/$SEG.sha256" 2>/dev/null)" "$(sum "$T/pg_wal/$SEG")"
expect_eq "the object decrypts and decompresses to the segment" "$(tail -n +2 "$WAL/$SEG.gz.age" | gunzip 2>/dev/null)" "the contents of the segment"

echo "-- the same segment again, as after a crash before PostgreSQL recorded it"
printf 'SENTINEL' > "$WAL/$SEG.gz.age"
rc=$(run_archive "$T/pg_wal/$SEG" "$SEG")
expect_eq "identical content is a success" "$rc" 0
expect_eq "nothing was uploaded again" "$(cat "$WAL/$SEG.gz.age")" "SENTINEL"
cleanup_sandbox

echo "-- the same name with other content is refused and nothing is replaced"
setup
run_archive "$T/pg_wal/$SEG" "$SEG" > /dev/null
printf 'SENTINEL' > "$WAL/$SEG.gz.age"
hash_before=$(cat "$WAL/$SEG.sha256" 2>/dev/null)
rc=$(run_archive "$T/pg_wal/other" "$SEG")
expect_nonzero "different content is refused" "$rc"
expect_eq "the stored object is untouched" "$(cat "$WAL/$SEG.gz.age")" "SENTINEL"
expect_eq "the stored hash is untouched" "$(cat "$WAL/$SEG.sha256" 2>/dev/null)" "$hash_before"
cleanup_sandbox

echo "-- the hash is there but the object never arrived (a crash between the two uploads)"
setup
run_archive "$T/pg_wal/$SEG" "$SEG" > /dev/null
rm -f "$WAL/$SEG.gz.age"
rc=$(run_archive "$T/pg_wal/$SEG" "$SEG")
expect_eq "exit 0" "$rc" 0
expect_exists "the object is uploaded now" "$WAL/$SEG.gz.age"
cleanup_sandbox

echo "-- the object is there but its hash is not (written by no version of the script): refused"
setup
printf 'SENTINEL' > "$WAL/$SEG.gz.age"
rc=$(run_archive "$T/pg_wal/$SEG" "$SEG")
expect_nonzero "an object that cannot be compared is not trusted" "$rc"
expect_eq "it is not replaced" "$(cat "$WAL/$SEG.gz.age")" "SENTINEL"
cleanup_sandbox

echo "-- failures"
setup
export FAKE_RCLONE_FAIL="cat=1"
rc=$(run_archive "$T/pg_wal/$SEG" "$SEG")
expect_nonzero "a failure reading the stored hash is a failure, not 'absent'" "$rc"
expect_missing "nothing was uploaded" "$WAL/$SEG.gz.age"
unset FAKE_RCLONE_FAIL
cleanup_sandbox

setup
export FAKE_RCLONE_FAIL="copyto=1"
rc=$(run_archive "$T/pg_wal/$SEG" "$SEG")
expect_nonzero "a failing upload is a failure" "$rc"
unset FAKE_RCLONE_FAIL
cleanup_sandbox

setup
: > "$T/recipients.txt"; rm -f "$T/recipients.txt"
rc=$(run_archive "$T/pg_wal/$SEG" "$SEG")
expect_nonzero "missing age recipients is a failure" "$rc"
expect_missing "no object" "$WAL/$SEG.gz.age"
cleanup_sandbox

setup
bash "$ARCHIVE" onlyone > /dev/null 2>&1; rc=$?
expect_eq "the wrong number of arguments exits 2" "$rc" 2
cleanup_sandbox

echo "-- a timeline history file"
setup
printf '1\t0/3000000\tno recovery target specified\n' > "$T/pg_wal/00000002.history"
rc=$(run_archive "$T/pg_wal/00000002.history" 00000002.history)
expect_eq "exit 0" "$rc" 0
expect_exists "stored like a segment" "$WAL/00000002.history.gz.age"
cleanup_sandbox

finish
