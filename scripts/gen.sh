#!/usr/bin/env bash
# #1147: every generated file (.drover/arch.toml `generated`): `just gen`, arch-check on a lane and CI's local/gen run it.
set -euo pipefail
cd "$(dirname "$0")/.."
nextest=${NEXTEST:-$(command -v cargo-nextest 2>/dev/null || find "${XDG_CACHE_HOME:-$HOME/.cache}/gatekeeper/tools" -name cargo-nextest -type f 2>/dev/null | head -n 1 || true)}
if [ -n "$nextest" ]; then
  run_test() { "$nextest" nextest run --status-level fail --final-status-level none --locked "$@"; }
else
  run_test() { cargo nextest run --status-level fail --final-status-level none --locked "$@"; }
fi
run_test -p drover-api --features ts -E 'test(/export_/)'
sh scripts/web-install.sh
npm --prefix web run build
cargo build -q --locked -p drover --bin drover
drover="${CARGO_TARGET_DIR:-target}/debug/drover"
"$drover" diagram > docs/workflow.md
BLESS=1 run_test -p drover-serve --test suite -E 'test(/^brief_golden::/)'
BLESS=1 run_test -p drover-serve --test suite -E 'test(/^flow_table::/)'
BLESS=1 run_test -p drover-serve --test suite -E 'test(/^screen_fixtures::every_served_screen/)'
"$drover" config show --md > docs/config/limits.md
find fleet.example.d -type f | LC_ALL=C sort | xargs cat > fleet.example.toml
./.gatekeeper/run fixture core/hygiene/shared-names --to crates/serve/tests/golden/private-names
