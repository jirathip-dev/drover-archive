#!/bin/sh
# Draws screens/*.json with blocks' own renderer at the repo's pin, by `blocks check --shot`, at 390 and 1440.
# BLOCKS_SHOT: the pinned blocks checkout's web/shot/cli.ts, with playwright (webkit), esbuild and react resolvable.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
: "${BLOCKS_SHOT:?set BLOCKS_SHOT to web/shot/cli.ts of the pinned blocks checkout}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
node "$here/fixtures.mjs"
mkdir -p "$work/.blocks"
ln -s "$here/screens" "$work/screens"
printf '{ "screens": ["screens"], "kinds": [], "harness": [["node", "--no-warnings", "%s"]] }\n' "$BLOCKS_SHOT" > "$work/.blocks/guard.json"
cd "$work"
for f in "$here"/screens/*.json; do
  n=$(basename "$f" .json)
  blocks check --shot "$n"
  for w in 390 1440; do cp "shots/$w/$n/$n.png" "$here/$n-$w.png"; done
done
blocks check --all --format text --out "$here/check-lint.txt"
blocks check --all --render --format text --out "$here/check-render.txt" || true
