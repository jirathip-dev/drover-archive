#!/usr/bin/env bash
# #1587: runs a ui-webkit gate's command with Playwright's WebKit on NODE_PATH (pinned, so the engine never moves
# without a commit). #2587: everywhere, CI or a local check: it installs the pinned Playwright when missing (the OS
# packages only in CI) and fails when it cannot, so a gate never passes without running its test.
set -euo pipefail
cd "$(dirname "$0")/.."
pw="${RUNNER_TEMP:-$PWD/target}/pw"
export NODE_PATH="$pw/node_modules"
if ! node -e "require('playwright')" 2>/dev/null; then
  npm install --no-save --no-audit --no-fund --prefix "$pw" playwright@1.63.0
  npx --prefix "$pw" playwright install ${CI:+--with-deps} webkit
  node -e "require('playwright')"
fi
exec "$@"
