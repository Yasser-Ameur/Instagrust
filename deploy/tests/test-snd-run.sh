#!/usr/bin/env bash
# deploy/snd-run: runs snd as the snd user with the variables of one env file, which the runbook
# uses for `snd migrate` and every `snd admin` command.
. "$(dirname "$0")/lib.sh"
RUN="$DEPLOY_DIR/snd-run"
sandbox
export SND_BIN="$TESTS_DIR/fake/snd" FAKE_LOG="$T/fake.log"
: > "$FAKE_LOG"
printf 'SND_DATABASE_URL=postgres://snd_app:x@127.0.0.1/snd\n' > "$T/env.app"
printf 'SND_MIGRATE_DATABASE_URL=postgres://snd_owner:y@127.0.0.1/snd\n' > "$T/env.migrate"

out=$(bash "$RUN" "$T/env.app" admin verify-audit --config /etc/snd/config.toml 2>&1); rc=$?
expect_eq "exit 0" "$rc" 0
expect_eq "snd gets the arguments" "$(printf '%s\n' "$out" | sed -n 's/^args: //p')" "admin verify-audit --config /etc/snd/config.toml"
expect_eq "the app URL reached snd" "$(printf '%s\n' "$out" | sed -n 's/^app url set: //p')" yes
expect_eq "the migrate URL did not" "$(printf '%s\n' "$out" | sed -n 's/^migrate url set: //p')" ""
expect_eq "it ran as the snd user" "$(grep -c '^runuser as snd$' "$FAKE_LOG")" 1

out=$(bash "$RUN" "$T/env.migrate" migrate --config /etc/snd/config.toml 2>&1)
expect_eq "the migrate file gives only the migrate URL" "$(printf '%s\n' "$out" | sed -n 's/^migrate url set: //p;s/^app url set: /app:/p' | tr '\n' ' ')" "app: yes "

bash "$RUN" "$T/no-such-env" migrate > /dev/null 2>&1; rc=$?
expect_nonzero "a missing env file fails" "$rc"
bash "$RUN" > /dev/null 2>&1; rc=$?
expect_eq "no arguments exits 2" "$rc" 2
cleanup_sandbox
finish
