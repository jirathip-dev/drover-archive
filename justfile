# #375: the board's TS types, `assets/types/api.d.ts`, from the Rust payload types (crates/api/src/api.rs and the
# core rows); CI fails when the committed file differs.
types:
    cargo test -p drover-api --features ts export_bindings

# Every gate CI runs (the core, rust and ts packs and .gatekeeper/gates/), as CI runs them; `drover turn done` runs only the lint gates the diff touches (#2156).
check:
    ./.gatekeeper/run check

# #1147: every generated file (.drover/arch.toml `generated`); arch-check runs it and fails on a difference.
gen:
    bash scripts/gen.sh

# #680: the deterministic simulation's long batch: `just sim [n] [--reach]` replays the saved seeds
# (crates/serve/tests/sim/seeds/*.toml) first, then n (default 500) random seeds from DROVER_SIM_FROM (default 1000),
# each failing seed printed with its trace and written to target/sim-corpus/found/<seed>.toml; `--reach` (#3014) then
# fails on any hard state no random seed reached. Replay one with `DROVER_SIM_SEED=<n> cargo test -p drover-serve --test sim`.
# #3014: `just sim --pr` is the PR gate (local/sim-pr): the gate scenarios with every hard state reached, the saved
# seeds, then fixed seeds up to 50 runs, in a debug build; local/sim-nightly runs `just sim 5000 --reach` and
# `just sim --hunt 10`. DROVER_SIM_JOBS (default 4) caps the runs at a time.
# #688: `just sim --hunt [minutes]` (default 10) is the flow-guided search: its corpus and each minimised failure
# (a found/<name>.toml, `DROVER_SIM_PLAN=...` replays it) go to target/sim-corpus.
sim *args:
    #!/usr/bin/env bash
    set -euo pipefail
    set -- {{args}}
    if [ "${1:-}" = --hunt ]; then
        DROVER_SIM_HUNT_MINUTES="${2:-10}" DROVER_SIM_CORPUS="${DROVER_SIM_CORPUS:-{{justfile_directory()}}/target/sim-corpus}" \
            exec cargo test --release --locked -p drover-serve --test sim hunt -- --ignored --exact --nocapture
    fi
    if [ "${1:-}" = --pr ]; then
        active=$(grep -l '^state = "active"' {{justfile_directory()}}/crates/serve/tests/sim/seeds/*.toml | wc -l)
        DROVER_SIM_N=$(( active < 50 ? 50 - active : 0 )) exec cargo test --locked -p drover-serve --test sim -- \
            --include-ignored --exact gate_scenarios_hold_always_and_reach_every_sometimes random_seeds
    fi
    if [ "${2:-}" = --reach ]; then export DROVER_SIM_REACH=1; fi
    DROVER_SIM_N="${1:-500}" exec cargo test --release --locked -p drover-serve --test sim random_seeds -- --ignored

# #1750: blocks check on fixtures/screens (.blocks/guard.json); INTEGRATION: only what changed since origin/$INTEGRATION, GUARD_OUT: the JSON outcome there (turn done's UI check).
guard:
    #!/usr/bin/env bash
    set -euo pipefail
    args=(check)
    if [ -n "${INTEGRATION:-}" ]; then args+=(--base "origin/$INTEGRATION"); fi
    if [ -n "${GUARD_OUT:-}" ]; then args+=(--format json --out "$GUARD_OUT"); fi
    exec cargo run -q --locked -p drover-blocks -- "${args[@]}"

# #3240: blocks-shot (.blocks/guard.json harness, from web/node_modules) draws every fixture at 390 and 1440 into shots/<width>/<fixture>/, then probes each at 390 (blocks check --render).
shots:
    #!/usr/bin/env bash
    set -euo pipefail
    sh scripts/web-install.sh
    npx --prefix web playwright install ${CI:+--with-deps} webkit
    args=(check)
    for f in fixtures/screens/*.json fixtures/screens/desk/*.json; do args+=(--shot "$(basename "$f" .json)"); done
    cargo run -q --locked -p drover-blocks -- "${args[@]}"
    exec cargo run -q --locked -p drover-blocks -- check --all --render

# #3240: the nightly sweep, as blocks' own guard-sweep: just shots, then a seeded explore walk of every fixture, replayed in blocks-shot (seed: the day of the year); a failing walk is kept as shots/explore/<fixture>/<walk>.steps.json.
guard-sweep seed=`date +%j` minutes="10":
    just shots
    cargo run -q --locked -p drover-blocks -- check --all --explore --render --seed {{seed}} --minutes {{minutes}}

# #3240: blocks theme gate on drover's pinned theme alone (.blocks/guard.json theme): its brand and variant at the pinned commit, both modes through the contrast gate.
theme-gate:
    #!/usr/bin/env bash
    set -euo pipefail
    pin() { python3 -c 'import json, sys; print(json.load(open(".blocks/guard.json"))["theme"].get(sys.argv[1], ""))' "$1"; }
    repo=$(pin repo) commit=$(pin commit) brand=$(pin brand) variant=$(pin variant)
    dir="${CARGO_TARGET_DIR:-target}/theme-gate"
    rm -rf "${dir:?}"
    mkdir -p "$dir/themes/$brand/variants"
    git init -q "$dir/git"
    git -C "$dir/git" fetch -q --filter=blob:none "$repo" "$commit"
    git -C "$dir/git" show "$commit:themes/$brand/theme.json" > "$dir/themes/$brand/theme.json"
    if [ -n "$variant" ]; then git -C "$dir/git" show "$commit:themes/$brand/variants/$variant.json" > "$dir/themes/$brand/variants/$variant.json"; fi
    exec cargo run -q --locked -p drover-blocks -- theme gate "$dir"
