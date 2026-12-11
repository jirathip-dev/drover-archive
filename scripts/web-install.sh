#!/bin/sh
# Cached `npm --prefix web ci` keyed on web/package-lock.json sha256 so PR gates skip reinstalls when unchanged.
set -eu
cd "$(dirname "$0")/.."
stamp=web/node_modules/.lock.sha256
hash=$({ sha256sum web/package-lock.json 2>/dev/null || shasum -a 256 web/package-lock.json; } | cut -d' ' -f1)
if [ -d web/node_modules ] && [ "$(cat "$stamp" 2>/dev/null || true)" = "$hash" ]; then
    exit 0
fi
npm --prefix web ci --no-audit --no-fund # sha256sum cached
printf '%s\n' "$hash" > "$stamp"
