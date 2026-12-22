#!/usr/bin/env bash
# The export archive path through the real Caddy and the real snd: a local copy of deploy/Caddyfile
# (names, ports and folders replaced, automatic HTTPS off) in front of `snd serve` on a scratch
# PostgreSQL cluster. The media host matches the path after dot segments, empty segments and escapes
# are resolved, and hands snd the path as it came, so every spelling of the archive layout reaches
# snd. Each one must be answered as the clean path is: the archive while its export is ready, and
# the answer for a missing archive (404, the same bytes) for an archive no export names.
#
# Needs caddy (on PATH or CADDY_EXE), PostgreSQL 16 or later (PG_BIN_DIR, as test-roles.sh), curl and
# a built snd (SND_BIN, else $CARGO_TARGET_DIR/debug/snd); without any of them the test says SKIPPED
# and exits 0, and the skip is the thing to read.
# Ports: PG_TEST_PORT (default 5860) for the database, and MEDIA_PORT, APP_PORT, SND_PORT and
# METRICS_PORT (defaults 5864 to 5867) for the stack.
. "$(dirname "$0")/lib.sh"

caddy_bin=$(command -v caddy || true)
[ -z "$caddy_bin" ] && [ -n "${CADDY_EXE:-}" ] && caddy_bin=$CADDY_EXE
bin=${PG_BIN_DIR:-}
if [ -z "$bin" ] && command -v initdb > /dev/null 2>&1; then bin=$(dirname "$(command -v initdb)"); fi
snd_bin=${SND_BIN:-}
for candidate in "${CARGO_TARGET_DIR:-target}/debug/snd" "${CARGO_TARGET_DIR:-target}/debug/snd.exe"; do
    [ -z "$snd_bin" ] && [ -x "$candidate" ] && snd_bin=$candidate
done
missing=
[ -z "$caddy_bin" ] && missing="caddy"
{ [ -z "$bin" ] || { [ ! -x "$bin/initdb" ] && [ ! -x "$bin/initdb.exe" ]; }; } && missing="$missing initdb"
[ -z "$snd_bin" ] && missing="$missing snd"
command -v curl > /dev/null 2>&1 || missing="$missing curl"
if [ -n "$missing" ]; then
    echo "SKIPPED: not found:$missing, so the archive spellings were not run against the real Caddy and snd"
    exit 0
fi
pg_port=${PG_TEST_PORT:-5860}
media_port=${MEDIA_PORT:-5864}
app_port=${APP_PORT:-5865}
snd_port=${SND_PORT:-5866}
metrics_port=${METRICS_PORT:-5867}
media="http://127.0.0.1:$media_port"
app="http://127.0.0.1:$app_port"

T=$(mktemp -d)
Tn=$T
command -v cygpath > /dev/null && Tn=$(cygpath -m "$T")
caddy_pid=
snd_pid=
cleanup() {
    [ -n "$snd_pid" ] && kill "$snd_pid" 2> /dev/null
    [ -n "$caddy_pid" ] && kill "$caddy_pid" 2> /dev/null
    sleep 1
    [ -n "$snd_pid" ] && kill -9 "$snd_pid" 2> /dev/null
    [ -n "$caddy_pid" ] && kill -9 "$caddy_pid" 2> /dev/null
    "$bin/pg_ctl" -D "$Tn/data" -m fast stop > /dev/null 2>&1
    rm -rf "$T"
}
trap cleanup EXIT

# A scratch cluster and the roles and database snd expects (deploy/roles.sql is tested apart).
"$bin/initdb" -D "$Tn/data" -U postgres -A trust -E UTF8 > "$T/initdb.log" 2>&1 || { cat "$T/initdb.log" >&2; fail "initdb failed"; finish; exit 1; }
"$bin/pg_ctl" -D "$Tn/data" -l "$Tn/pg.log" -w -o "-p $pg_port -c listen_addresses=127.0.0.1 -c unix_socket_directories=" start > /dev/null 2>&1 \
    || "$bin/pg_ctl" -D "$Tn/data" -l "$Tn/pg.log" -w -o "-p $pg_port -c listen_addresses=127.0.0.1" start > "$T/start.log" 2>&1 \
    || { cat "$T/start.log" "$T/pg.log" >&2; fail "the scratch cluster did not start"; finish; exit 1; }
sql() { "$bin/psql" -X -q -h 127.0.0.1 -p "$pg_port" -U postgres -d postgres -Atc "$1" > /dev/null; }
sql "CREATE ROLE sn_owner NOLOGIN"
sql "CREATE ROLE sn_app NOLOGIN"
sql "CREATE ROLE spell_owner LOGIN IN ROLE sn_owner"
sql "CREATE ROLE spell_app LOGIN IN ROLE sn_app"
sql "CREATE DATABASE spell OWNER sn_owner"

# snd as a deployment runs it, with the media host serving only what the file server cannot: the
# development media route is off, so snd answers export archives and nothing else under /m/.
mkdir -p "$T/var/blobs" "$T/web"
printf '<p>index</p>' > "$T/web/index.html"
sed -e "s#^listen = .*#listen = \"127.0.0.1:$snd_port\"#" \
    -e "s#^metrics_listen = .*#metrics_listen = \"127.0.0.1:$metrics_port\"#" \
    -e "s#^public_origin = .*#public_origin = \"$app\"#" \
    -e "s#^root = .*#root = \"$Tn/var\"#" \
    -e "s#^public_media_prefix = .*#public_media_prefix = \"$media/m/\"#" \
    -e "s#^dev_serve_media = .*#dev_serve_media = false#" \
    -e 's#^allow_weak_sandbox = .*#allow_weak_sandbox = true#' "$DEPLOY_DIR/dev.toml" > "$T/snd.toml"
export SND_DATABASE_URL="postgres://spell_app@127.0.0.1:$pg_port/spell"
export SND_MIGRATE_DATABASE_URL="postgres://spell_owner@127.0.0.1:$pg_port/spell"
"$snd_bin" migrate --config "$Tn/snd.toml" > "$T/migrate.log" 2>&1 || { cat "$T/migrate.log" >&2; fail "snd migrate failed"; finish; exit 1; }
"$snd_bin" serve --config "$Tn/snd.toml" > "$T/snd.log" 2>&1 &
snd_pid=$!

# The shipped Caddyfile with its names, ports and folders replaced, as test-headers.sh does, and the
# proxy pointed at this snd.
{
    sed -e '0,/^{$/s//{\n    auto_https off\n    admin off/' -e "s#/var/log/caddy/caddy.log#$Tn/caddy-file.log#" \
        -e "s#https://app.example.org#$app#g" -e "s#https://media.example.org#$media#g" \
        -e "s#^media.example.org {#http://127.0.0.1:$media_port {#" \
        -e "s#^app.example.org {#http://127.0.0.1:$app_port {#" \
        -e "s#127.0.0.1:8080#127.0.0.1:$snd_port#g" \
        -e "s#/var/lib/snd/blobs#$Tn/var/blobs#g" -e "s#/srv/snd/web#$Tn/web#g" "$DEPLOY_DIR/Caddyfile"
} > "$T/Caddyfile"
"$caddy_bin" validate --config "$T/Caddyfile" --adapter caddyfile > "$T/validate.log" 2>&1 || { cat "$T/validate.log" >&2; fail "the local copy of the Caddyfile is not valid"; finish; exit 1; }
"$caddy_bin" run --config "$T/Caddyfile" --adapter caddyfile > "$T/caddy.log" 2>&1 &
caddy_pid=$!
for _ in $(seq 1 60); do
    curl -s -o /dev/null "http://127.0.0.1:$snd_port/api/v1/healthz" && curl -s -o /dev/null "$app/" && break
    sleep 0.5
done
curl -s -o /dev/null "http://127.0.0.1:$snd_port/api/v1/healthz" || { cat "$T/snd.log" >&2; fail "snd did not start"; finish; exit 1; }

# An account, an export and its link, through the app host, as a browser does.
terms=$(curl -s "$app/api/v1/meta" | sed -e 's/.*"terms_version":\([0-9]*\).*/\1/')
b64() { head -c "$1" /dev/zero | tr '\0' "$2" | base64 | tr -d '\n'; }
body=$(printf '{"username":"spell","password":"correct horse battery staple","birth_month":"1990-05","terms_version":%s,"invite_code":null,"identity":{"identity_key":"%s","escrow":"%s","escrow_salt":"%s"}}' \
    "$terms" "$(b64 32 a)" "$(b64 48 b)" "$(b64 16 c)")
curl -s -D "$T/signup.head" -o /dev/null -H "Origin: $app" -H 'Content-Type: application/json' -d "$body" "$app/api/v1/auth/signup/password"
cookie=$(grep -i '^set-cookie:' "$T/signup.head" | head -1 | sed -e 's/^[^:]*: *//' -e 's/;.*//' | tr -d '\r')
[ -n "$cookie" ] || { cat "$T/signup.head" >&2; fail "the account was not made"; finish; exit 1; }
api() { curl -s -H "Origin: $app" -H 'Content-Type: application/json' -H "Cookie: $cookie" "$@"; }
export_id=$(api -X POST -d '{}' "$app/api/v1/me/export" | sed -e 's/.*"export_id":"\([0-9]*\)".*/\1/')
link=
for _ in $(seq 1 60); do
    link=$(api "$app/api/v1/me/export/$export_id" | sed -n 's/.*"download_url":"\([^"]*\)".*/\1/p')
    [ -n "$link" ] && break
    sleep 0.5
done
[ -n "$link" ] || { cat "$T/snd.log" >&2; fail "the export did not become ready"; finish; exit 1; }
key=${link#"$media/m/"}
ab=${key%%/*}
rest=${key#*/}
cd_=${rest%%/*}
name=${rest#*/}
unknown_name=$(printf '7%.0s' $(seq 1 64)).tar

# answer <path>: the status, the size and a hash of the body of one raw request through the media host.
answer() {
    curl -s --path-as-is -o "$T/body" -w '%{http_code}' "$media$1" > "$T/code"
    echo "$(cat "$T/code") $(wc -c < "$T/body" | tr -d ' ') $(sha256sum < "$T/body" | cut -c1-16)"
}
# spellings <a> <b> <name>: the layout written with dot segments, empty segments and escapes.
spellings() {
    printf '%s\n' "/m//$1/$2/$3" "/m/$1//$2/$3" "/m/./$1/$2/$3" "/m/$1/../$1/$2/$3" "/x/../m/$1/$2/$3" \
        "//m/$1/$2/$3" "/m/$1%2F$2/$3" "/m/$1%2f$2/$3" "/m/%2e%2e/m/$1/$2/$3" "/m/$1/$2/$3?x=1"
}

clean_real=$(answer "/m/$key")
clean_unknown=$(answer "/m/ab/cd/$unknown_name")
expect_eq "the clean archive path is the archive" "${clean_real%% *}" 200
expect_eq "the clean path of an unknown archive is a 404 with snd's body" "${clean_unknown%% *}" 404
case "$clean_unknown" in 404\ 0\ *) fail "the unknown archive answered no bytes: snd was not reached" ;; esac

while IFS= read -r path; do
    expect_eq "$path is answered as the clean archive path" "$(answer "$path")" "$clean_real"
done < <(spellings "$ab" "$cd_" "$name")
while IFS= read -r path; do
    expect_eq "$path is answered as the clean path of an unknown archive" "$(answer "$path")" "$clean_unknown"
done < <(spellings ab cd "$unknown_name")

# What does not clean to the layout is no archive, and holds no bytes of one.
for path in "/m/$key/" "/m/$ab%252F$cd_/$name" "/m/$ab/$cd_/x/$name" "/m/$ab/../../$key" "/m/$ab/$cd_/$name.x"; do
    got=$(answer "$path")
    [ "${got%% *}" = 200 ] && fail "$path was answered with a 200" || pass "$path is not answered as an archive ($got)"
done
finish
