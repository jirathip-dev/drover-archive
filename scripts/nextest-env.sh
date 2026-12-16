#!/bin/sh
# #3210: the one environment every nextest gate runs its tests in (local/test-1..4 and the nightly local/coverage), so
# a test sees the same open-file limit, scratch TMPDIR and git config in the PR shards as under coverage.
# `nextest-env.sh <command>...` runs the command there and fails it when it leaves a fleet-test-* temp dir (#535).
set -u
[ "$(ulimit -n)" = unlimited ] || [ "$(ulimit -n)" -ge 4096 ] || ulimit -n 4096 || ulimit -n "$(ulimit -Hn)" || true
tmp=$(mktemp -d /tmp/drover-test.XXXXXX) || exit 1
cleanup() { chmod -R u+rwx -- "${tmp:?}" 2>/dev/null || true; rm -rf -- "${tmp:?}"; }
trap cleanup EXIT INT TERM
export TMPDIR="$tmp"
printf '[core]\n\tfsync = none\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n' > "$tmp/gitconfig"
export GIT_CONFIG_NOSYSTEM=1
export GIT_CONFIG_GLOBAL="$tmp/gitconfig"
status=0
"$@" || status=$?
left=$(find "$tmp" -maxdepth 1 -name 'fleet-test-*')
if [ -n "$left" ]; then echo "test temp dirs left behind:"; echo "$left"; status=1; fi
exit "$status"
