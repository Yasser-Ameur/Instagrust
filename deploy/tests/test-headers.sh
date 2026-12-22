#!/usr/bin/env bash
# scripts/check-headers.sh against a real Caddy serving a local copy of deploy/Caddyfile: names,
# ports and paths replaced, automatic HTTPS off, a scratch web folder and a scratch blob folder.
# snd is not started, so /api/* answers 502 and is not exercised; the export archive is the one
# thing the media host hands to snd, so a second site of the same Caddy stands in for it, answers
# that path with the headers snd's media route sets and marks every response X-Reached-Snd, so a
# request that got there can be told from one the file server or the media host refused. Needs caddy on PATH or CADDY_EXE;
# without it the test says SKIPPED and exits 0, and the skip is the thing to read.
# Uses ports 5861 (media host), 5862 (app host) and 5863 (stand-in for snd); override with
# MEDIA_PORT, APP_PORT and SND_PORT.
. "$(dirname "$0")/lib.sh"

caddy_bin=$(command -v caddy || true)
[ -z "$caddy_bin" ] && [ -n "${CADDY_EXE:-}" ] && caddy_bin=$CADDY_EXE
if [ -z "$caddy_bin" ]; then
    echo "SKIPPED: caddy is not installed here, so scripts/check-headers.sh was not run"
    exit 0
fi
media_port=${MEDIA_PORT:-5861}
app_port=${APP_PORT:-5862}
snd_port=${SND_PORT:-5863}
media="http://127.0.0.1:$media_port"
app="http://127.0.0.1:$app_port"

T=$(mktemp -d)
# Caddy on Windows is a native program and does not understand /tmp/...; give it a drive path.
Tn=$T
command -v cygpath > /dev/null && Tn=$(cygpath -m "$T")
mkdir -p "$T/web/_app/immutable" "$T/blobs/ab/cd"
# Over 512 bytes, the least Caddy compresses, as a real index.html is.
for i in $(seq 1 30); do printf '<p>a line of the page that makes this file longer than the least size that is compressed</p>\n'; done > "$T/web/index.html"
printf '{"version":"1"}' > "$T/web/_app/version.json"
printf 'export default 1;\n' > "$T/web/_app/immutable/x.js"
head -c 4096 /dev/urandom > "$T/blobs/ab/cd/abcd0123.bin"
# An export archive is named by the layout of the blob store: two levels of two hex digits and 64.
hex64=$(printf 'ab%.0s' $(seq 1 32))
archive_path="/m/ab/cd/$hex64.tar"
head -c 2048 /dev/urandom > "$T/blobs/ab/cd/$hex64.tar"
# A .tar the archive layout does not name: it must never be served as a file.
head -c 2048 /dev/urandom > "$T/blobs/ab/cd/abcd0456.tar"
head -c 2048 /dev/urandom > "$T/blobs/ab/cd/abcd0789.priv"
head -c 4096 /dev/urandom > "$T/web/_app/immutable/logo.png"
for i in $(seq 1 100); do printf 'export const line%s = "a line of script that is long enough to be compressed";\n' "$i"; done > "$T/web/_app/immutable/big.js"

{
    # The shipped Caddyfile opens with one global block (the log); the test adds its two options to
    # it, because a Caddyfile may hold only one.
    sed -e '0,/^{$/s//{\n    auto_https off\n    admin off/' -e "s#/var/log/caddy/caddy.log#$Tn/caddy-file.log#" \
        -e "s#https://app.example.org#$app#g" -e "s#https://media.example.org#$media#g" \
        -e "s#^media.example.org {#http://127.0.0.1:$media_port {#" \
        -e "s#^app.example.org {#http://127.0.0.1:$app_port {#" \
        -e "s#127.0.0.1:8080#127.0.0.1:$snd_port#g" \
        -e "s#/var/lib/snd/blobs#$Tn/blobs#g" -e "s#/srv/snd/web#$Tn/web#g" "$DEPLOY_DIR/Caddyfile"
    cat << EOF
# What snd's media route answers for an export archive (crates/sn-api/src/platform.rs).
http://127.0.0.1:$snd_port {
    handle_path /m/* {
        root * $Tn/blobs
        header {
            Access-Control-Allow-Origin "$app"
            Cross-Origin-Resource-Policy "cross-origin"
            X-Content-Type-Options "nosniff"
            Cache-Control "private, no-store"
            Content-Disposition "attachment"
        }
        file_server
    }
    # Whatever path reaches this site is marked, an answer for /m/* or not.
    header X-Reached-Snd "1"
}
EOF
} > "$T/Caddyfile"
"$caddy_bin" validate --config "$T/Caddyfile" --adapter caddyfile > "$T/validate.log" 2>&1 || { cat "$T/validate.log" >&2; fail "the local copy of the Caddyfile is not valid"; finish; exit 1; }

"$caddy_bin" run --config "$T/Caddyfile" --adapter caddyfile > "$T/caddy.log" 2>&1 &
pid=$!
stop_caddy() { kill "$pid" 2> /dev/null; sleep 1; kill -9 "$pid" 2> /dev/null; rm -rf "$T"; }
trap stop_caddy EXIT
for _ in $(seq 1 40); do
    curl -s -o /dev/null "$app/" && break
    sleep 0.5
done

bash "$REPO_DIR/scripts/check-headers.sh" "$app/" "$media/m/ab/cd/abcd0123.bin" "$media$archive_path" > "$T/check.out" 2> "$T/check.err"
rc=$?
cat "$T/check.out"
cat "$T/check.err" >&2
expect_eq "scripts/check-headers.sh exits 0 against the real Caddy" "$rc" 0

# Only the archive layout reaches snd: every other path ending in .tar, in any case or encoding,
# is refused by the media host and never served from the blob folder.
# probe <path>: the status, whether snd was reached and the size of the body, of one raw request.
probe() {
    curl -s --path-as-is -o "$T/body" -D "$T/head" -w '%{http_code}' "$media$1" > "$T/code"
    reached=no
    grep -qi '^x-reached-snd: 1' "$T/head" && reached=yes
    echo "$(cat "$T/code") $reached $(wc -c < "$T/body" | tr -d ' ')"
}
expect_eq "an archive path reaches snd" "$(probe "$archive_path" | cut -d' ' -f1,2)" "200 yes"
for refused in "/api/v1/x.tar" "/x.tar" "/m/ab/cd/abcd0456.tar" "/m/ab/cd/$hex64.TAR" \
    "/m/ab/cd/$hex64.Tar" "/m/ab/cd/$hex64.t%2561r" \
    "/m/ab/cd/$hex64.tar.x/../$hex64.TAR" "/m/ab/$hex64.tar" "/m/ab/cd/ef/$hex64.tar" \
    "/m/ab/cd/${hex64}0.tar" "/m/AB/cd/$hex64.tar"; do
    expect_eq "$refused is not answered by snd and holds no bytes" "$(probe "$refused")" "404 no 0"
done
# Caddy matches the decoded path, so the percent encoded spelling of the archive path is the archive
# path: snd answers it, which is its own check of the database, and the file server never does.
expect_eq "an encoded archive path reaches snd and not the file server" "$(probe "/m/ab/cd/$hex64.t%61r" | cut -d' ' -f1,2)" "200 yes"
expect_eq "an ordinary blob is still served by the file server" "$(probe /m/ab/cd/abcd0123.bin | cut -d' ' -f1,2)" "200 no"
# The photo of an Instant is stored under an extension the media host never serves: the answer is
# the empty 404 of a blob that is not there, and the file is never read.
status_of() { curl -s -o /dev/null -w '%{http_code}' "$1"; }
body_of() { curl -s "$1" | wc -c | tr -d ' '; }
expect_eq "a private blob is a 404 on the media host" "$(status_of "$media/m/ab/cd/abcd0789.priv")" 404
expect_eq "a private blob has no body" "$(body_of "$media/m/ab/cd/abcd0789.priv")" "$(body_of "$media/m/ab/cd/abcd9999.priv")"
expect_eq "a blob that is not there is a 404 too" "$(status_of "$media/m/ab/cd/abcd9999.priv")" 404

# Already compressed media is not re-encoded on the app host either, text is.
encoding_of() { curl -s -D - -o /dev/null -H "Accept-Encoding: gzip" "$1" | tr -d '\r' | awk -F': ' 'tolower($1)=="content-encoding"{print $2}'; }
expect_eq "a png on the app host is not re-encoded" "$(encoding_of "$app/_app/immutable/logo.png")" ""
expect_eq "a script on the app host is compressed" "$(encoding_of "$app/_app/immutable/big.js")" "gzip"
finish
