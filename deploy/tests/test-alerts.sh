#!/usr/bin/env bash
# deploy/alerts/snd.rules.yml: parses, and the two job alerts also fire for the first dead job of a
# kind. sn_jobs_dead_total and sn_jobs_dead_hook_failures_total are registered the first time a job
# of a kind dies (crates/sn-jobs/src/lib.rs, `count`), so the series starts at 1 and
# `increase(...) > 0` never sees the step from nothing to one. This test reads the file only; it
# does not evaluate the expressions (no promtool here).
. "$(dirname "$0")/lib.sh"
RULES="$DEPLOY_DIR/alerts/snd.rules.yml"

py=""
for c in python3 py python; do
    if command -v "$c" > /dev/null 2>&1 && "$c" -c 'import yaml' > /dev/null 2>&1; then py=$c; break; fi
done
if [ -z "$py" ]; then
    echo "SKIPPED: no python with the yaml module, so the alert rules were not parsed"
    exit 0
fi

out=$("$py" -I - "$RULES" <<'PY'
import sys, yaml
doc = yaml.safe_load(open(sys.argv[1], encoding="utf-8"))
rules = [r for g in doc["groups"] for r in g["rules"]]
names = [r["alert"] for r in rules]
print("count", len(rules))
print("unique", len(set(names)) == len(names))
print("complete", all("expr" in r and r.get("labels", {}).get("severity") in ("page", "ticket") for r in rules))
for r in rules:
    if r["alert"] in ("SndJobDead", "SndJobDeadHookFailed"):
        e = " ".join(str(r["expr"]).split())
        print(r["alert"], "increase" in e, "unless" in e and "offset" in e, "max by (kind)" in e)
PY
)
rc=$?
expect_eq "the rules parse" "$rc" 0
expect_eq "there are 15 rules" "$(printf '%s\n' "$out" | sed -n 's/^count //p')" 15
expect_eq "alert names are unique" "$(printf '%s\n' "$out" | sed -n 's/^unique //p')" True
expect_eq "every rule has an expr and a severity of page or ticket" "$(printf '%s\n' "$out" | sed -n 's/^complete //p')" True
for a in SndJobDead SndJobDeadHookFailed; do
    expect_eq "$a keeps the increase clause and adds one for a series that is new" "$(printf '%s\n' "$out" | sed -n "s/^$a //p")" "True True True"
done
finish
