#!/usr/bin/env bash
# snd-restore-drill: a scratch cluster that starts from a Debian base
# backup (which carries no postgresql.conf, pg_hba.conf or pg_ident.conf), a wait that times out,
# and a check that WAL was replayed before the cluster counts as restored.
. "$(dirname "$0")/lib.sh"
DRILL="$BACKUP_DIR/snd-restore-drill"

setup() {
    sandbox
    # A Debian style data directory: no configuration files in it.
    mkdir -p "$T/src/base" "$T/src/pg_wal"
    printf '18\n' > "$T/src/PG_VERSION"
    printf 'LABEL: snd-test\n' > "$T/src/backup_label"
    { echo STAND-IN-AGE-V1; tar -c -C "$T/src" . | gzip -c; } > "$BASE/20260130T000000Z.tar.gz.age"
    printf 'start_segment=000000010000000000000003\n' > "$BASE/20260130T000000Z.ok"
    for s in 000000010000000000000003 000000010000000000000004 000000010000000000000005; do
        { echo STAND-IN-AGE-V1; printf 'wal %s' "$s" | gzip -c; } > "$WAL/$s.gz.age"
    done
    export SND_AGE_IDENTITY="$T/identity.txt"
    export FAKE_LOG="$T/fake.log"
    : > "$FAKE_LOG"
    mkdir -p "$T/scratch"
}
run_drill() { bash "$DRILL" "$T/scratch" 5499 > "$T/out" 2> "$T/err"; echo $?; }

echo "-- a good drill"
setup
export FAKE_PSQL_LSN=0/5000028
rc=$(run_drill)
expect_eq "exit 0" "$rc" 0
expect_exists "a postgresql.conf is generated in the scratch data directory" "$T/scratch/data/postgresql.conf"
expect_exists "a pg_hba.conf is generated" "$T/scratch/data/pg_hba.conf"
expect_exists "a pg_ident.conf is generated" "$T/scratch/data/pg_ident.conf"
expect_eq "the scratch cluster never archives" "$(grep -c '^archive_mode = off' "$T/scratch/data/postgresql.conf")" 1
expect_eq "the scratch cluster has no network" "$(grep -c "^listen_addresses = ''" "$T/scratch/data/postgresql.conf")" 1
expect_eq "recovery.signal is set" "$([ -f "$T/scratch/data/recovery.signal" ] && echo yes)" yes
expect_eq "restore_command is snd-wal-fetch" "$(grep -c 'snd-wal-fetch %f %p' "$T/scratch/data/postgresql.auto.conf")" 1
expect_eq "the server was started" "$(grep -c '^pg_ctl start' "$FAKE_LOG")" 1
expect_eq "the output says how far WAL was replayed" "$(grep -c 'replayed WAL up to 0/5000028' "$T/out")" 1
cleanup_sandbox

echo "-- recovery stopped before the newest archived segment"
setup
export FAKE_PSQL_LSN=0/3000028
rc=$(run_drill)
expect_nonzero "the drill fails: the WAL was not replayed to the end of the archive" "$rc"
expect_eq "it says so" "$(grep -c 'replayed' "$T/err")" 1
cleanup_sandbox

echo "-- the cluster never leaves recovery"
setup
export FAKE_PSQL_LSN=0/5000028 FAKE_PSQL_STUCK=1 SND_DRILL_WAIT_SECONDS=3
start=$(date +%s)
rc=$(timeout 60 bash "$DRILL" "$T/scratch" 5499 > "$T/out" 2> "$T/err"; echo $?)
took=$(($(date +%s) - start))
expect_nonzero "the wait ends with a failure" "$rc"
if [ "$took" -lt 40 ]; then pass "and it ends by itself, in $took s"; else fail "it took $took s"; fi
unset FAKE_PSQL_STUCK SND_DRILL_WAIT_SECONDS
cleanup_sandbox

echo "-- no completed base backup"
setup
rm -f "$BASE/20260130T000000Z.ok"
rc=$(run_drill)
expect_nonzero "exit non zero" "$rc"
cleanup_sandbox

echo "-- the scratch folder is not empty"
setup
touch "$T/scratch/x"
rc=$(run_drill)
expect_eq "exit 2" "$rc" 2
cleanup_sandbox

echo "-- the private key is not readable"
setup
export SND_AGE_IDENTITY="$T/no-such-key"
rc=$(run_drill)
expect_nonzero "exit non zero" "$rc"
cleanup_sandbox

finish
