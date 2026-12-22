#!/usr/bin/env bash
# The 30 day limit on logs that name a user number (the privacy notice promises it): snd logs to the
# journal under its own namespace, whose retention is 28 days, and Caddy's own log rolls out after
# 672 hours (28 days). Both also start a new file every day: the journal deletes whole files, and
# Caddy deletes old files only when it starts a new one, so without a daily new file a quiet
# instance would keep its newest file, and every line in it, past the limit. The 28 days kept, one
# day for the file that holds the oldest line and one day of slack before a deletion add up to the
# 30 days the notice states. These checks read the shipped files; they do not run systemd or Caddy.
. "$(dirname "$0")/lib.sh"

unit="$DEPLOY_DIR/snd.service"
journal="$DEPLOY_DIR/journald@snd.conf"
caddyfile="$DEPLOY_DIR/Caddyfile"

grep -qx 'LogNamespace=snd' "$unit" && pass "snd.service logs to the snd journal namespace" \
    || fail "snd.service has no LogNamespace=snd line"
if [ -f "$journal" ]; then
    grep -qx 'MaxRetentionSec=28day' "$journal" && pass "the snd journal keeps 28 days" \
        || fail "journald@snd.conf has no MaxRetentionSec=28day line"
    grep -qx 'MaxFileSec=1day' "$journal" && pass "the snd journal starts a new file every day" \
        || fail "journald@snd.conf has no MaxFileSec=1day line"
else
    fail "deploy/journald@snd.conf is missing"
fi
grep -Eq '^[[:space:]]*roll_keep_for 672h$' "$caddyfile" && pass "Caddy's log rolls out after 672 hours" \
    || fail "the Caddyfile has no roll_keep_for 672h line"
grep -Eq '^[[:space:]]*roll_interval 24h$' "$caddyfile" && pass "Caddy's log starts a new file every 24 hours" \
    || fail "the Caddyfile has no roll_interval 24h line"
# No access log: it would write every visitor's internet address.
if grep -Eq '^[[:space:]]*log[[:space:]]*(\{|$)' "$caddyfile" && grep -Eq 'log_name|access' "$caddyfile"; then
    fail "the Caddyfile turns on an access log"
else
    pass "the Caddyfile writes no access log"
fi
# HSTS: two years with includeSubDomains, never preload by default.
hsts=$(grep -c 'Strict-Transport-Security "max-age=63072000; includeSubDomains"' "$caddyfile")
expect_eq "both hosts send the two year HSTS with includeSubDomains" "$hsts" 2
grep -qi 'preload' <(grep 'Strict-Transport-Security' "$caddyfile") && fail "HSTS carries preload" || pass "HSTS carries no preload"
finish
