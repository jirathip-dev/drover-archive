#!/bin/sh
# Pure-git check for .drover/append-only.toml: fails if any line in an append-only contract file was removed or changed.
set -eu
cd "$(dirname "$0")/.."
base=${1:-HEAD^1}
globs=$(
    {
        cat .drover/append-only.toml 2>/dev/null || true
        git show "$base:.drover/append-only.toml" 2>/dev/null || true
    } | grep -oE '"[^"]+"' | tr -d '"' | sort -u
)
[ -n "$globs" ] || exit 0
# shellcheck disable=SC2086
bad=$(git diff -U0 "$base" -- $globs | awk '
    /^--- a\// { file = substr($0, 7); next }
    /^@@ -/ {
        s = substr($0, 5)
        sub(/[^0-9].*/, "", s)
        line = s + 0
        next
    }
    /^-/ && !/^--- / {
        text = substr($0, 2)
        gsub(/^[[:space:]]+|[[:space:]]+$/, "", text)
        printf "%s:%d: `%s` removed or changed in an append-only file: a breaking change is /api/v2\n", file, line, text
        line++
    }
')
if [ -n "$bad" ]; then
    printf '%s\n' "$bad"
    exit 1
fi
