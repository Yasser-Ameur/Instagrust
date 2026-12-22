#!/usr/bin/env bash
# The kernel half of THREAT-MODEL AS5 and DESIGN 3.1, 4.9.5: the decoder sandbox reaches its Full
# level only with Landlock ABI 3 or later (Linux 6.2 or later) and seccomp. Run on the production
# machine before the first start, and again after any kernel or boot parameter change.
#
#   deploy/check-landlock.sh                 the kernel checks
#   deploy/check-landlock.sh http://127.0.0.1:9091/metrics    also the answer of a running snd
#
# A shell cannot ask for the ABI number itself (it is a system call), so this checks what the
# number follows from: the kernel release (ABI 3 came with 6.2), Landlock in the active security
# modules, and seccomp. The authoritative answer is `snd serve`'s own probe, which the second form
# reads: sn_media_sandbox_weak must be 0. Exit 0 when every check passed, 1 when one failed.
set -uo pipefail

failures=0
pass() { echo "ok   $1"; }
fail() {
    echo "FAIL $1" >&2
    failures=$((failures + 1))
}

if [ "$(uname -s)" != Linux ]; then
    echo "not a Linux machine: the sandbox has no Landlock here" >&2
    exit 1
fi

release=$(uname -r)
major=${release%%.*}
rest=${release#*.}
minor=${rest%%[!0-9]*}
if [ "$major" -gt 6 ] || { [ "$major" -eq 6 ] && [ "${minor:-0}" -ge 2 ]; }; then
    pass "kernel $release is 6.2 or later (Landlock ABI 3)"
else
    fail "kernel $release is older than 6.2, so Landlock is below ABI 3 and the sandbox stays Weak. Debian 12 ships 6.1: install the kernel of bookworm-backports (linux-image-amd64) or use Debian 13; Ubuntu 22.04: the HWE kernel, or 24.04. Which kernel your release offers is not verified here: read uname -r after the install"
fi

if [ -r /sys/kernel/security/lsm ]; then
    if tr ',' '\n' < /sys/kernel/security/lsm | grep -qx landlock; then
        pass "landlock is in the active security modules ($(cat /sys/kernel/security/lsm))"
    else
        fail "landlock is not in /sys/kernel/security/lsm ($(cat /sys/kernel/security/lsm)); add it to the lsm= boot parameter"
    fi
else
    fail "/sys/kernel/security/lsm is not readable (securityfs not mounted)"
fi

if grep -q '^Seccomp:' /proc/self/status; then
    pass "seccomp is supported by this kernel"
else
    fail "this kernel reports no seccomp support"
fi

if [ "$#" -ge 1 ]; then
    metric=$(curl -sS --max-time 10 "$1" | awk '$1 == "sn_media_sandbox_weak" {print $2}')
    case "$metric" in
        0) pass "snd reports sn_media_sandbox_weak 0: its own probe found the Full level" ;;
        1) fail "snd reports sn_media_sandbox_weak 1: its own probe found a weaker level, see its log line for the detail" ;;
        *) fail "no sn_media_sandbox_weak in the answer of $1 (is snd serve running?)" ;;
    esac
fi

if [ "$failures" -ne 0 ]; then
    echo "$failures check(s) failed" >&2
    exit 1
fi
echo "all checks passed"
