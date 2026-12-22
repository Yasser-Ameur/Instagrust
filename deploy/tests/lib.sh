#!/usr/bin/env bash
# Shared helpers of the deploy tests. Source it from a test file. The tests run the real scripts
# of deploy/ against stand-in binaries (deploy/tests/fake) put first on PATH. They prove control
# flow only: which exit code, which object is kept or deleted, what is left on disk. They prove
# nothing about age, rclone, PostgreSQL, systemd or any provider.

TESTS_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
DEPLOY_DIR=$(cd "$TESTS_DIR/.." && pwd)
REPO_DIR=$(cd "$DEPLOY_DIR/.." && pwd)
BACKUP_DIR="$DEPLOY_DIR/backup"

passed=0
failed=0

pass() { passed=$((passed + 1)); echo "ok   $1"; }
fail() { failed=$((failed + 1)); echo "FAIL $1" >&2; }

# expect_eq <name> <got> <want>
expect_eq() {
    if [ "$2" = "$3" ]; then pass "$1"; else fail "$1: got '$2', want '$3'"; fi
}
# expect_nonzero <name> <exit code>
expect_nonzero() {
    if [ "$2" -ne 0 ]; then pass "$1 (exit $2)"; else fail "$1: exited 0, want non zero"; fi
}
expect_exists() { if [ -e "$2" ]; then pass "$1"; else fail "$1: $2 is missing"; fi; }
expect_missing() { if [ ! -e "$2" ]; then pass "$1"; else fail "$1: $2 exists"; fi; }

finish() {
    echo "$passed passed, $failed failed"
    [ "$failed" -eq 0 ]
}

# sandbox: a fresh scratch folder T, a fake remote, the stand-ins first on PATH and an env file.
sandbox() {
    T=$(mktemp -d)
    export FAKE_REMOTE="$T/remote"
    mkdir -p "$FAKE_REMOTE/snd-pg/base" "$FAKE_REMOTE/snd-pg/wal"
    export PATH="$TESTS_DIR/fake:$PATH"
    unset FAKE_RCLONE_FAIL FAKE_RCLONE_CAT_PARTIAL FAKE_PGBB_FAIL FAKE_PSQL_STUCK FAKE_PSQL_LSN \
        FAKE_PSQL_STARTSEG FAKE_LOG SND_AGE_IDENTITY
    : > "$T/recipients.txt"
    : > "$T/identity.txt"
    : > "$T/rclone.conf"
    cat > "$T/env" <<EOF
SND_OFFSITE=offsite:snd-pg
RCLONE_CONFIG=$T/rclone.conf
SND_AGE_RECIPIENTS=$T/recipients.txt
PG_BIN=$TESTS_DIR/fake
SND_BASE_KEEP_DAYS=30
SND_WAL_KEEP_DAYS=31
SND_STORAGE_ROOT=$T/storage
RESTIC_REPOSITORY=rclone:offsite:snd-blobs
RESTIC_PASSWORD_FILE=$T/restic-password
RESTIC_CACHE_DIR=$T/restic-cache
EOF
    export SND_BACKUP_ENV="$T/env"
    BASE="$FAKE_REMOTE/snd-pg/base"
    WAL="$FAKE_REMOTE/snd-pg/wal"
}

cleanup_sandbox() { [ -n "${T:-}" ] && rm -rf "$T"; }

# age_file <file> <days>: make the file's modification time that many days old.
age_file() { touch -d "@$(($(date +%s) - $2 * 86400))" "$1"; }

# put_base <stamp> <days old> <start segment | none | plain>: a completed base backup (object and
# marker). A marker holds `start_segment=<name>`; `plain` writes the old marker `done`.
put_base() {
    printf 'STAND-IN-AGE-V1\nbase %s\n' "$1" > "$BASE/$1.tar.gz.age"
    case $3 in
        plain) printf 'done\n' > "$BASE/$1.ok" ;;
        *) printf 'start_segment=%s\n' "$3" > "$BASE/$1.ok" ;;
    esac
    age_file "$BASE/$1.tar.gz.age" "$2"
    age_file "$BASE/$1.ok" "$2"
}
# put_failed_base <stamp> <days old>: an object with no marker, a base backup that never finished.
put_failed_base() {
    printf 'half\n' > "$BASE/$1.tar.gz.age"
    age_file "$BASE/$1.tar.gz.age" "$2"
}
# put_wal <segment name> <days old>
put_wal() {
    printf 'STAND-IN-AGE-V1\nwal %s\n' "$1" > "$WAL/$1.gz.age"
    age_file "$WAL/$1.gz.age" "$2"
}
