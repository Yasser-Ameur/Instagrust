#!/usr/bin/env bash
# Fails when the product name appears in a tracked file's content or path outside product.toml,
# docs/ and the three documented public surfaces README.md, DESIGN.md (the root visual identity)
# and site/ (the landing page) (DESIGN 4.1, ADR-1, Revision 76). The match ignores case and reads
# binary files as text.
#
# product.toml rule, shared with crates/sn-core/build.rs: exactly one line whose key is `name`,
# of the form   name = "<value>"   with optional spaces and an optional trailing `# comment`,
# where <value> is not empty and holds no `"` or backslash. Anything else is malformed.
#
# Exit codes: 0 no match, 1 the name was found, 2 malformed product.toml or a read error.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

valid='^[[:space:]]*name[[:space:]]*=[[:space:]]*"[^"\\]+"[[:space:]]*(#.*)?$'
keyed='^[[:space:]]*name[[:space:]]*='
lines=$(tr -d '\r' < product.toml)
keyed_count=$(printf '%s\n' "$lines" | grep -cE "$keyed" || true)
valid_count=$(printf '%s\n' "$lines" | grep -cE "$valid" || true)
if [ "$keyed_count" != 1 ] || [ "$valid_count" != 1 ]; then
    echo "product.toml must hold exactly one line: name = \"<value>\" (optionally followed by a # comment)" >&2
    exit 2
fi
name=$(printf '%s\n' "$lines" | grep -E "$valid" | sed -E 's/^[^"]*"([^"]*)".*$/\1/')

# Every tracked file must be readable: a file deleted from the working tree is an error.
missing=$(git ls-files --deleted)
if [ -n "$missing" ]; then
    echo "tracked files are missing from the working tree:" >&2
    echo "$missing" >&2
    exit 2
fi

# git grep exits 0 on a match, 1 on none and anything else on an error.
status=0
found=$(git grep -a -l -i -F -e "$name" -- . ':(exclude)product.toml' ':(exclude)docs/' ':(exclude)README.md' ':(exclude)DESIGN.md' ':(exclude)site/') || status=$?
if [ "$status" != 0 ] && [ "$status" != 1 ]; then
    echo "searching the tracked files failed (exit $status)" >&2
    exit 2
fi

paths=$(git ls-files -- . ':(exclude)product.toml' ':(exclude)docs/' ':(exclude)README.md' ':(exclude)DESIGN.md' ':(exclude)site/' | grep -i -F -- "$name" || true)

if [ -n "$found" ] || [ -n "$paths" ]; then
    echo "the product name appears outside product.toml, docs/, README.md, DESIGN.md and site/ in:" >&2
    [ -z "$found" ] || echo "$found" >&2
    [ -z "$paths" ] || printf '%s\n' "$paths" | sed 's/^/path: /' >&2
    exit 1
fi
echo "product name check passed"
