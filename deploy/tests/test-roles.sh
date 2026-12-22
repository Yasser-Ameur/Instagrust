#!/usr/bin/env bash
# deploy/roles.sql against a scratch PostgreSQL cluster: the two passwords come from files (never
# an argument of psql, which any user can read in the process list), the monitoring role has pg_monitor
# and no password, and a second run changes nothing. Needs initdb, pg_ctl and psql from a
# PostgreSQL 16 or later: PG_BIN_DIR names their folder, else they are taken from PATH; without
# them the test says SKIPPED and exits 0. Uses port 5860 (override with PG_TEST_PORT).
. "$(dirname "$0")/lib.sh"

bin=${PG_BIN_DIR:-}
if [ -z "$bin" ] && command -v initdb > /dev/null 2>&1; then bin=$(dirname "$(command -v initdb)"); fi
if [ -z "$bin" ] || [ ! -x "$bin/initdb" ] && [ ! -x "$bin/initdb.exe" ]; then
    echo "SKIPPED: no initdb found (set PG_BIN_DIR), so deploy/roles.sql was not run"
    exit 0
fi
port=${PG_TEST_PORT:-5860}
T=$(mktemp -d)
Tn=$T
command -v cygpath > /dev/null && Tn=$(cygpath -m "$T")
cleanup() { "$bin/pg_ctl" -D "$Tn/data" -m immediate stop > /dev/null 2>&1; rm -rf "$T"; }
trap cleanup EXIT

"$bin/initdb" -D "$Tn/data" -U postgres -A trust -E UTF8 > "$T/initdb.log" 2>&1 || { cat "$T/initdb.log" >&2; fail "initdb failed"; finish; exit 1; }
"$bin/pg_ctl" -D "$Tn/data" -l "$Tn/pg.log" -w -o "-p $port -c listen_addresses=127.0.0.1 -c unix_socket_directories=" start > /dev/null 2>&1 \
    || "$bin/pg_ctl" -D "$Tn/data" -l "$Tn/pg.log" -w -o "-p $port -c listen_addresses=127.0.0.1" start > "$T/start.log" 2>&1 \
    || { cat "$T/start.log" "$T/pg.log" >&2; fail "the scratch cluster did not start"; finish; exit 1; }
sql() { "$bin/psql" -X -h 127.0.0.1 -p "$port" -U postgres -d postgres -Atc "$1"; }

printf 'owner-secret-for-the-test' > "$T/owner.pw"
printf 'app-secret-for-the-test\n' > "$T/app.pw"
roles() { "$bin/psql" -X -h 127.0.0.1 -p "$port" -U postgres -d postgres -v db=snd -v owner_pw_file="$Tn/owner.pw" -v app_pw_file="$Tn/app.pw" -f "$DEPLOY_DIR/roles.sql" > "$T/roles.out" 2>&1; echo $?; }

echo "-- the passwords are not given as arguments"
rc=$(roles)
expect_eq "roles.sql runs with password files" "$rc" 0
expect_eq "snd_owner has a scram password" "$(sql "select left(rolpassword, 13) from pg_authid where rolname = 'snd_owner'")" "SCRAM-SHA-256"
expect_eq "snd_app has a scram password" "$(sql "select left(rolpassword, 13) from pg_authid where rolname = 'snd_app'")" "SCRAM-SHA-256"
expect_eq "snd_owner is in sn_owner" "$(sql "select count(*) from pg_auth_members m join pg_roles r on r.oid = m.roleid join pg_roles u on u.oid = m.member where r.rolname = 'sn_owner' and u.rolname = 'snd_owner'")" 1
expect_eq "the database exists, owned by sn_owner" "$(sql "select pg_get_userbyid(datdba) from pg_database where datname = 'snd'")" sn_owner
expect_eq "postgres_exporter can log in" "$(sql "select rolcanlogin from pg_roles where rolname = 'postgres_exporter'")" t
expect_eq "postgres_exporter has no password" "$(sql "select rolpassword is null from pg_authid where rolname = 'postgres_exporter'")" t
expect_eq "postgres_exporter is a member of pg_monitor only" "$(sql "select string_agg(r.rolname, ',' order by r.rolname) from pg_auth_members m join pg_roles r on r.oid = m.roleid join pg_roles u on u.oid = m.member where u.rolname = 'postgres_exporter'")" pg_monitor
expect_eq "postgres_exporter is no superuser and creates nothing" "$(sql "select rolsuper::text || rolcreaterole::text || rolcreatedb::text || rolreplication::text from pg_roles where rolname = 'postgres_exporter'")" falsefalsefalsefalse
expect_eq "the password text is not in the output of the run" "$(grep -c 'secret-for-the-test' "$T/roles.out")" 0

echo "-- a second run changes nothing"
before=$(sql "select md5(string_agg(rolname || coalesce(rolpassword, ''), ',' order by rolname)) from pg_authid where rolname like 'snd%' or rolname like 'sn_%' or rolname = 'postgres_exporter'")
printf 'another-secret' > "$T/owner.pw"
rc=$(roles)
expect_eq "exit 0" "$rc" 0
expect_eq "no role or password changed" "$(sql "select md5(string_agg(rolname || coalesce(rolpassword, ''), ',' order by rolname)) from pg_authid where rolname like 'snd%' or rolname like 'sn_%' or rolname = 'postgres_exporter'")" "$before"

echo "-- a missing or empty password file stops the run before any role is made"
for stmt in "drop database snd" "drop role snd_owner" "drop role snd_app" "drop role sn_app" "drop role sn_owner" "drop role postgres_exporter"; do sql "$stmt" > /dev/null; done
rm -f "$T/owner.pw"
rc=$(roles)
expect_nonzero "a missing password file fails" "$rc"
expect_eq "no role was created" "$(sql "select count(*) from pg_roles where rolname in ('snd_owner', 'snd_app', 'postgres_exporter')")" 0
: > "$T/owner.pw"
rc=$(roles)
expect_nonzero "an empty password file fails" "$rc"
expect_eq "still no role" "$(sql "select count(*) from pg_roles where rolname in ('snd_owner', 'snd_app', 'postgres_exporter')")" 0

finish
