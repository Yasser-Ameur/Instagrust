#!/usr/bin/env bash
# snd-wal-fetch, the restore_command. PostgreSQL 18 documentation, section
# 19.5.5 (restore_command): a non zero exit means "not in the archive" and recovery then ends and
# the server comes up; only a signal or a shell error (exit above 125 in practice) aborts recovery.
# So exit 1 may mean only "this segment is not in the archive", and every other failure must exit
# above 125, and none may leave a file behind.
. "$(dirname "$0")/lib.sh"
FETCH="$BACKUP_DIR/snd-wal-fetch"

SEG=000000010000000000000011

# put_object <segment> <content>: a WAL object as snd-wal-archive writes it.
put_object() { { echo STAND-IN-AGE-V1; printf '%s' "$2" | gzip -c; } > "$WAL/$1.gz.age"; }

run_fetch() { # run_fetch <name>; the destination is $T/dest/RECOVERYXLOG
    mkdir -p "$T/dest"
    bash "$FETCH" "$1" "$T/dest/RECOVERYXLOG" > "$T/out" 2> "$T/err"
    echo $?
}
expect_hard() { # a code above 125 aborts recovery
    if [ "$2" -gt 125 ]; then pass "$1 (exit $2)"; else fail "$1: exit $2 is read by PostgreSQL as 'not in the archive'"; fi
}
expect_clean() { expect_eq "$1" "$(ls -A "$T/dest" | wc -l | tr -d ' ')" 0; }

setup() {
    sandbox
    put_object 000000010000000000000010 "older"
    put_object "$SEG" "the segment"
    export SND_AGE_IDENTITY="$T/identity.txt"
}

echo "-- a segment that is in the archive"
setup
rc=$(run_fetch "$SEG")
expect_eq "exit 0" "$rc" 0
expect_eq "the plaintext is written" "$(cat "$T/dest/RECOVERYXLOG")" "the segment"
expect_eq "nothing but the destination is left" "$(ls -A "$T/dest")" "RECOVERYXLOG"
cleanup_sandbox

echo "-- a segment that is not in the archive: exit 1, the one code that means end of archive"
setup
rc=$(run_fetch 000000010000000000000099)
expect_eq "exit 1" "$rc" 1
expect_clean "no .part and no file is left"
rc=$(run_fetch 00000002.history)
expect_eq "a missing history file is exit 1 too" "$rc" 1
expect_clean "nothing is left after the history file either"
cleanup_sandbox

echo "-- every other failure must stop recovery"
setup
export FAKE_RCLONE_FAIL="cat=1"
rc=$(run_fetch "$SEG")
expect_hard "a transient rclone failure" "$rc"
expect_clean "no file is left after it"
unset FAKE_RCLONE_FAIL
cleanup_sandbox

setup
export FAKE_RCLONE_CAT_PARTIAL=1
rc=$(run_fetch "$SEG")
expect_hard "a download that breaks half way" "$rc"
expect_clean "no .part is left after it"
unset FAKE_RCLONE_CAT_PARTIAL
cleanup_sandbox

setup
export SND_AGE_IDENTITY="$T/no-such-key.txt"
rc=$(run_fetch "$SEG")
expect_hard "an unreadable private key" "$rc"
expect_clean "no .part is left after it"
cleanup_sandbox

setup
{ echo STAND-IN-AGE-V1; echo "this is not gzip"; } > "$WAL/$SEG.gz.age"
rc=$(run_fetch "$SEG")
expect_hard "an object that does not decompress" "$rc"
expect_clean "no .part is left after it"
cleanup_sandbox

setup
export SND_BACKUP_ENV="$T/no-such-env"
rc=$(run_fetch "$SEG")
expect_hard "a missing settings file" "$rc"
expect_clean "nothing is left after it"
cleanup_sandbox

setup
unset SND_AGE_IDENTITY
rc=$(run_fetch "$SEG")
expect_hard "SND_AGE_IDENTITY not set" "$rc"
cleanup_sandbox

setup
bash "$FETCH" onlyone > "$T/out" 2> "$T/err"; rc=$?
expect_hard "the wrong number of arguments" "$rc"
cleanup_sandbox

echo "-- an archive that cannot be told from an empty or unreachable one is not 'end of archive'"
setup
rm -rf "$WAL"
rc=$(run_fetch "$SEG")
expect_hard "the wal folder is not found at all" "$rc"
expect_clean "nothing is left after it"
cleanup_sandbox

setup
rm -f "$WAL"/*
rc=$(run_fetch "$SEG")
expect_hard "the archive holds nothing at all" "$rc"
cleanup_sandbox

setup
export FAKE_RCLONE_FAIL="cat=3 lsf=1"
rc=$(run_fetch "$SEG")
expect_hard "rclone says not found but the archive cannot be listed" "$rc"
unset FAKE_RCLONE_FAIL
cleanup_sandbox

finish
