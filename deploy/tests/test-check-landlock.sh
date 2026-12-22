#!/usr/bin/env bash
# deploy/check-landlock.sh against a stand-in uname and a stand-in metrics page. The checks of
# /sys/kernel/security/lsm and /proc depend on the machine running the test, so only the kernel
# line, the platform line and the metric line are asserted here.
. "$(dirname "$0")/lib.sh"
CHECK="$DEPLOY_DIR/check-landlock.sh"
sandbox

kernel() { # kernel <release>: prints the script's output for that kernel
    FAKE_UNAME_S=Linux FAKE_UNAME_R=$1 bash "$CHECK" 2>&1
}
for r in 5.15.0-100-generic 6.1.0-18-amd64 6.0.9; do
    out=$(kernel "$r")
    expect_eq "kernel $r is refused" "$(printf '%s\n' "$out" | grep -c '^FAIL kernel')" 1
done
for r in 6.2.0 6.8.0-45-generic 6.10.1 6.12.57+deb13-amd64 7.0.1; do
    out=$(kernel "$r")
    expect_eq "kernel $r is accepted" "$(printf '%s\n' "$out" | grep -c '^ok   kernel')" 1
done
out=$(kernel 6.1.0-18-amd64)
expect_eq "a refused kernel says how to get a newer one" "$(printf '%s\n' "$out" | grep -c 'bookworm-backports')" 1

out=$(FAKE_UNAME_S=MINGW64_NT FAKE_UNAME_R=3.5 bash "$CHECK" 2>&1); rc=$?
expect_eq "not Linux exits 1" "$rc" 1
expect_eq "and says so" "$(printf '%s\n' "$out" | grep -c 'not a Linux machine')" 1

for v in 0 1; do
    printf '# HELP x\nsn_media_sandbox_weak %s\n' "$v" > "$T/metrics"
    out=$(FAKE_METRICS="$T/metrics" FAKE_UNAME_R=6.8.0 bash "$CHECK" http://127.0.0.1:9091/metrics 2>&1)
    if [ "$v" = 0 ]; then
        expect_eq "metric 0 passes" "$(printf '%s\n' "$out" | grep -c '^ok   snd reports sn_media_sandbox_weak 0')" 1
    else
        expect_eq "metric 1 fails" "$(printf '%s\n' "$out" | grep -c '^FAIL snd reports sn_media_sandbox_weak 1')" 1
    fi
done
printf '# nothing\n' > "$T/metrics"
out=$(FAKE_METRICS="$T/metrics" FAKE_UNAME_R=6.8.0 bash "$CHECK" http://127.0.0.1:9091/metrics 2>&1)
expect_eq "an absent metric fails" "$(printf '%s\n' "$out" | grep -c '^FAIL no sn_media_sandbox_weak')" 1

cleanup_sandbox
finish
