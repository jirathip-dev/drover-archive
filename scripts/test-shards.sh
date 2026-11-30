#!/usr/bin/env bash
# #1162: CI's test shards. `test-shards.sh <n>` prints shard n's cargo target flags (`unit` is every crate's lib and
# bin tests). #1548: a target runs in the shard the newest scripts/test-shards.d/*.txt names for it (`<shard> <test
# target>` lines, the first line for a target counts), else in the shard its name hashes to; a line naming no test
# target or a shard outside 1 to 4 is ignored, so every target is in exactly one shard and a new test edits nothing.
# #1586: `test-shards.sh balance <nextest output>...` writes a new list from the PASS lines of nextest runs (a shard
# job's log, `gh run view --job <id> --log`): each target's summed test time, averaged over the logs that ran it,
# goes longest first to the shard with the least time so far. It removes the list before it.
# #2069: a crate's tests/main.rs folds its test files into one binary, `main`; each `mod` it names stays a target here,
# run by a nextest filter on `main`, and a log's `drover::main <module>::<test>` line counts for <module>.
set -euo pipefail
cd "$(dirname "$0")/.."
dir=scripts/test-shards.d
targets=$({ echo unit; ls crates/*/tests/*.rs crates/*/tests/*/main.rs; } | grep -v '/tests/main\.rs$' | sed -E 's|.*/tests/||; s|/main\.rs$||; s|\.rs$||' | sort)
folded=" $(sed -nE 's/^mod ([a-z0-9_]+);$/\1/p' crates/*/tests/main.rs 2>/dev/null | tr '\n' ' ' || true) "
case ${1:-} in
  balance)
    shift
    test $# -gt 0 || { echo "usage: $0 balance <nextest output>..." >&2; exit 2; }
    mkdir -p "$dir"
    new=$dir/$(date -u +%F).txt
    sed -E 's/(\^\[|\x1b)\[[0-9;]*m//g' "$@" | targets=$targets awk '
      FNR == 1 { file++ }
      match($0, /PASS \[ *[0-9.]+s\] (\([ 0-9]+\/[0-9]+\) )?[^ ]+ /) {
        m = split(substr($0, RSTART, RLENGTH), f, /[][ ]+/)
        bin = f[m - 1]
        t = (bin ~ /::/ && bin !~ /::bin\//) ? substr(bin, index(bin, "::") + 2) : "unit"
        if (t == "main") { rest = substr($0, RSTART + RLENGTH); t = substr(rest, 1, index(rest, "::") - 1) }
        secs[t] += f[2]
        if (seen[t] != file) { seen[t] = file; runs[t]++ }
      }
      END {
        n = split(ENVIRON["targets"], all, "\n")
        for (i = 1; i <= n; i++) w[all[i]] = runs[all[i]] ? secs[all[i]] / runs[all[i]] : 0
        for (i = 1; i <= n; i++) for (j = i + 1; j <= n; j++) if (w[all[j]] > w[all[i]]) { x = all[i]; all[i] = all[j]; all[j] = x }
        for (i = 1; i <= n; i++) {
          s = 1
          for (k = 2; k <= 4; k++) if (load[k] < load[s]) s = k
          load[s] += w[all[i]]
          print s, all[i]
        }
      }' | sort -k2 >"$new.tmp"
    mv "$new.tmp" "$new"
    find "$dir" -name '*.txt' ! -path "$new" -delete
    ;;
  [1-4])
    list=$(find "$dir" -name '*.txt' 2>/dev/null | LC_ALL=C sort | tail -1)
    sel= mods=
    for t in $targets; do
      s=$(test -z "$list" || awk -v t="$t" '$2 == t && $1 ~ /^[1-4]$/ { print $1; exit }' "$list")
      test "${s:-$(($(printf %s "$t" | cksum | cut -d' ' -f1) % 4 + 1))}" = "$1" || continue
      case $folded in *" $t "*) mods=${mods:+$mods|}$t; continue ;; esac
      if [ "$t" = unit ]; then
        printf -- '--lib --bins '; sel=${sel:+$sel|}'kind(lib)|kind(bin)'
      else
        printf -- '--test %s ' "$t"; sel=${sel:+$sel|}"binary(=$t)"
      fi
    done
    if [ -n "$mods" ]; then printf -- '--test main -E %s ' "${sel:+$sel|}(binary(=main)&test(/^($mods)::/))"; fi
    ;;
  *) echo "usage: $0 balance <nextest output>... | <1-4>" >&2; exit 2 ;;
esac
