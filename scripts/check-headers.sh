#!/usr/bin/env bash
# Checks the security response headers the spec requires (DESIGN 4.6, THREAT-MODEL section 9:
# `csp_headers` and `media_origin_headers`) against a running deployment, with curl alone.
#
#   scripts/check-headers.sh <app-page-url|-> <media-blob-url|-> [export-archive-url]
#
# The first argument is a page of the app host, whose Content-Security-Policy must be the policy of
# DESIGN 4.6, with the media host of the second argument as the media source. The second is the
# URL of one `.bin` blob on the media host, which must carry the headers of a download: nosniff,
# attachment, no Set-Cookie, Access-Control-Allow-Origin equal to the app origin, the exposed
# headers, a year of immutable caching, and a Range request answered 206 with a Content-Range.
# Both hosts also send Strict-Transport-Security and Referrer-Policy and the app host
# X-Content-Type-Options, the app page is compressed for a client that accepts it and a blob never
# is. The app page must also be `no-cache`, a missing `/_app/immutable/` chunk 404 without immutable
# caching, and the media host's root 404 (DESIGN 4.6).
# The optional third argument is the URL of one `.tar` export archive on the media host: it is a
# capability URL that expires (THREAT-MODEL T36), so it must be `Cache-Control: private, no-store`
# (no browser or CDN keeps it), a download, nosniff and with no cookie.
# A `-` skips that half. The app origin is the origin of the first argument; APP_ORIGIN wins when it
# is set (a deployment behind another name, or a local run).
#
# Exit codes: 0 every check passed, 1 a check failed, 2 bad usage or an unreachable URL.
set -uo pipefail

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
    echo "usage: $0 <app-page-url|-> <media-blob-url|-> [export-archive-url]" >&2
    exit 2
fi
app_url=$1
blob_url=$2
tar_url=${3:-}
if [ "$app_url" = "-" ] && [ "$blob_url" = "-" ]; then
    echo "nothing to check: both arguments are -" >&2
    exit 2
fi

origin_of() {
    printf '%s' "$1" | sed -E 's#^([a-zA-Z][a-zA-Z0-9+.-]*://[^/]+).*$#\1#'
}

failures=0
pass() { echo "ok   $1"; }
fail() {
    echo "FAIL $1" >&2
    failures=$((failures + 1))
}

# Prints the header block of the last response of a request, lower cased names, CRs removed.
# The request's own failure to connect is exit 2.
headers_of() {
    local out
    if ! out=$(curl -sS --max-time 20 -D - -o /dev/null "$@" 2>&1); then
        echo "cannot reach the server: $out" >&2
        return 2
    fi
    printf '%s\n' "$out" | tr -d '\r' | awk 'BEGIN{RS="\n\n"} {last=$0} END{print last}'
}

# header_value <block> <name>: the value of the first header of that name, trimmed, or nothing.
header_value() {
    printf '%s\n' "$1" | awk -v want="$(printf '%s' "$2" | tr 'A-Z' 'a-z')" '
        { i = index($0, ":"); if (i == 0) next
          name = tolower(substr($0, 1, i - 1))
          if (name == want) { v = substr($0, i + 1); sub(/^[ \t]+/, "", v); sub(/[ \t]+$/, "", v); print v; exit } }'
}

status_of() { printf '%s\n' "$1" | head -n 1 | awk '{print $2}'; }

app_origin=${APP_ORIGIN:-}
if [ -z "$app_origin" ] && [ "$app_url" != "-" ]; then
    app_origin=$(origin_of "$app_url")
fi

if [ "$app_url" != "-" ]; then
    media_origin=
    [ "$blob_url" != "-" ] && media_origin=$(origin_of "$blob_url")
    media_origin=${MEDIA_ORIGIN:-$media_origin}
    if [ -z "$media_origin" ]; then
        echo "the media origin is unknown: give a blob URL or set MEDIA_ORIGIN" >&2
        exit 2
    fi
    expected="default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data: ${media_origin}; media-src 'self' blob: ${media_origin}; connect-src 'self' ${media_origin}; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'self'"
    h=$(headers_of "$app_url") || exit 2
    got=$(header_value "$h" content-security-policy)
    if [ "$got" = "$expected" ]; then
        pass "app page: Content-Security-Policy is the policy of DESIGN 4.6"
    else
        fail "app page: Content-Security-Policy is '${got:-<absent>}', expected '$expected'"
    fi
    # The app host's caching (DESIGN 4.6): the page is revalidated after a deploy, and a chunk that
    # no longer exists answers 404 without the year of caching of the files that do exist.
    got=$(header_value "$h" cache-control)
    [ "$got" = "no-cache" ] && pass "app page: Cache-Control is no-cache" || fail "app page: Cache-Control is '${got:-<absent>}', expected 'no-cache'"
    # Transport and sniffing headers on the app host (DESIGN 4.6): two years of HSTS with
    # includeSubDomains and without preload, no Referer sent, no content type sniffing.
    for pair in "strict-transport-security|max-age=63072000; includeSubDomains" "referrer-policy|no-referrer" "x-content-type-options|nosniff"; do
        got=$(header_value "$h" "${pair%%|*}")
        [ "$got" = "${pair#*|}" ] && pass "app page: ${pair%%|*} is ${pair#*|}" || fail "app page: ${pair%%|*} is '${got:-<absent>}', expected '${pair#*|}'"
    done
    # Compression (DESIGN 4.6): a text page is sent compressed to a client that accepts it. The page
    # must be over 512 bytes, the least Caddy compresses.
    hz=$(headers_of -H "Accept-Encoding: gzip" "$app_url") || exit 2
    got=$(header_value "$hz" content-encoding)
    [ "$got" = "gzip" ] && pass "app page: Content-Encoding is gzip for a client that accepts it" || fail "app page: Content-Encoding is '${got:-<absent>}' for Accept-Encoding gzip, expected 'gzip' (is the page under 512 bytes?)"
    h=$(headers_of "$(origin_of "$app_url")/_app/immutable/check-headers-no-such-chunk.js") || exit 2
    got=$(header_value "$h" cache-control)
    if [ "$(status_of "$h")" = "404" ] && ! printf '%s' "$got" | grep -qi immutable; then
        pass "app host: a missing chunk answers 404 and is not cached as immutable"
    else
        fail "app host: a missing chunk answers $(status_of "$h") with Cache-Control '${got:-<absent>}', expected 404 and no immutable"
    fi
fi

if [ "$blob_url" != "-" ]; then
    if [ -z "$app_origin" ]; then
        echo "the app origin is unknown: give an app page URL or set APP_ORIGIN" >&2
        exit 2
    fi
    h=$(headers_of "$(origin_of "$blob_url")/") || exit 2
    [ "$(status_of "$h")" = "404" ] && pass "media host: a path outside /m/ answers 404" || fail "media host: a path outside /m/ answers $(status_of "$h"), expected 404"
    h=$(headers_of "$blob_url") || exit 2
    [ "$(status_of "$h")" = "200" ] && pass "media blob: 200" || fail "media blob: status $(status_of "$h"), expected 200"
    check() { # check <name> <expected value> [exact|contains]
        local got
        got=$(header_value "$h" "$1")
        if [ "${3:-exact}" = exact ] && [ "$got" = "$2" ]; then
            pass "media blob: $1 is $2"
        elif [ "${3:-exact}" = contains ] && printf '%s' "$got" | tr 'A-Z' 'a-z' | grep -qF "$(printf '%s' "$2" | tr 'A-Z' 'a-z')"; then
            pass "media blob: $1 holds $2"
        else
            fail "media blob: $1 is '${got:-<absent>}', expected '$2'"
        fi
    }
    check x-content-type-options nosniff
    check strict-transport-security "max-age=63072000; includeSubDomains"
    check referrer-policy no-referrer
    check content-disposition attachment contains
    check access-control-allow-origin "$app_origin"
    for exposed in Content-Range Content-Length Accept-Ranges; do
        check access-control-expose-headers "$exposed" contains
    done
    check cross-origin-resource-policy cross-origin
    check cache-control immutable contains
    check cache-control "max-age=31536000" contains
    cookie=$(header_value "$h" set-cookie)
    [ -z "$cookie" ] && pass "media blob: no Set-Cookie" || fail "media blob: Set-Cookie is '$cookie'"

    # Media is already compressed (or ciphertext) and is served by byte ranges: never re-encoded.
    hz=$(headers_of -H "Accept-Encoding: gzip, zstd" "$blob_url") || exit 2
    got=$(header_value "$hz" content-encoding)
    [ -z "$got" ] && pass "media blob: not re-encoded for a client that accepts gzip and zstd" || fail "media blob: Content-Encoding is '$got', a blob must be sent as stored"

    h=$(headers_of -H "Range: bytes=0-0" "$blob_url") || exit 2
    [ "$(status_of "$h")" = "206" ] && pass "media blob: a Range request is answered 206" || fail "media blob: a Range request is answered $(status_of "$h"), expected 206"
    range=$(header_value "$h" content-range)
    case "$range" in
        bytes\ 0-0/*) pass "media blob: Content-Range is '$range'" ;;
        *) fail "media blob: Content-Range is '${range:-<absent>}', expected 'bytes 0-0/<size>'" ;;
    esac

    h=$(headers_of -X OPTIONS -H "Origin: $app_origin" -H "Access-Control-Request-Method: GET" "$blob_url") || exit 2
    [ "$(status_of "$h")" = "204" ] && pass "media blob: the preflight is answered 204" || fail "media blob: the preflight is answered $(status_of "$h"), expected 204"
    allow=$(header_value "$h" access-control-allow-origin)
    [ "$allow" = "$app_origin" ] && pass "media blob: the preflight allows the app origin" || fail "media blob: the preflight allows '${allow:-<absent>}', expected '$app_origin'"
fi

if [ -n "$tar_url" ] && [ "$tar_url" != "-" ]; then
    h=$(headers_of "$tar_url") || exit 2
    [ "$(status_of "$h")" = "200" ] && pass "export archive: 200" || fail "export archive: status $(status_of "$h"), expected 200"
    got=$(header_value "$h" cache-control)
    [ "$got" = "private, no-store" ] && pass "export archive: Cache-Control is private, no-store" || fail "export archive: Cache-Control is '${got:-<absent>}', expected 'private, no-store' (an expiring capability URL must not be cached)"
    got=$(header_value "$h" content-disposition)
    printf '%s' "$got" | grep -qi attachment && pass "export archive: Content-Disposition is attachment" || fail "export archive: Content-Disposition is '${got:-<absent>}', expected attachment"
    got=$(header_value "$h" x-content-type-options)
    [ "$got" = "nosniff" ] && pass "export archive: nosniff" || fail "export archive: x-content-type-options is '${got:-<absent>}', expected 'nosniff'"
    got=$(header_value "$h" set-cookie)
    [ -z "$got" ] && pass "export archive: no Set-Cookie" || fail "export archive: Set-Cookie is '$got'"
fi

if [ "$failures" -ne 0 ]; then
    echo "$failures check(s) failed" >&2
    exit 1
fi
echo "all checks passed"
