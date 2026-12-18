/// `drover config show`: each `[limits]` key, its value and its doc line.
pub fn show(cfg: &super::Config, out: &mut dyn std::io::Write) -> anyhow::Result<()> {
    let vals = toml::Table::try_from(&cfg.limits)?;
    for (k, doc) in LIMIT_DOCS {
        let v = vals.get(*k).map_or("unset".into(), toml::Value::to_string);
        writeln!(out, "{k} = {v}  # {doc}")?;
    }
    Ok(())
}

/// Every `[limits]` key and what it sets, in docs/config/limits.md's order; `drover config show` prints them.
pub const LIMIT_DOCS: &[(&str, &str)] = &[
    ("stall_minutes", "a working lane with no event this long is stalled"),
    (
        "silent_minutes",
        "an ACP lane's open turn with no session event this long is cancelled and nudged",
    ),
    (
        "hang_minutes",
        "a lane `working` this long with an unchanged screen, ~0% CPU and no child process is hung: its turn is cancelled and prompted to continue; hung this long again, its work is saved to `wip/` and it respawns",
    ),
    (
        "ci_start_minutes",
        "a PR head with no checks this long after its push alerts `ci-missing`; a check run held this long alerts `check-held`, or is queued again when a load-scaled kill held it",
    ),
    (
        "ci_stuck_minutes",
        "a ready PR's check still pending this long after its run completed is re-run once, then alerts `ci-stuck`",
    ),
    (
        "ci_flaky_retries",
        "re-runs of a failed check's jobs a head gets before its red counts, `ci-rerun` why failed (0 = off; a fleet may set its own)",
    ),
    (
        "min_cpu_idle",
        "spawn refuses HOST_BUSY under this percent of the CPUs idle, averaged over `cpu_window_minutes` with drover's own drive, kick, housekeep and serve counted idle; `[hosts.<n>]` may set its own",
    ),
    (
        "cpu_window_minutes",
        "every CPU idle reading (admission, `hosts refresh`, `top`, doctor, serve, `check`) is the host's CPU ticks over this many minutes, from snapshots kept one a minute beside the state",
    ),
    (
        "overload_minutes",
        "CPU idle under `min_cpu_idle` this long alerts `host-overloaded` once, with the 5 busiest processes",
    ),
    (
        "swapout_rate",
        "pages swapped out per 2 s sample that count as swapping: spawn refuses HOST_BUSY at memory pressure warn only over it (critical always); `[hosts.<n>]` may set its own",
    ),
    ("min_free_gb", "spawn refuses DISK_LOW under this many GB free on `/`, a queued pipeline or check run waits (named in `drover pr` and `waiting`), and a red part ending under it is an infra try; housekeeping's first pass under it alerts `disk-low` once per episode and trims the pipeline cache at once"),
    (
        "worktree_budget_gb",
        "over this many GB of worktrees drive frees build folders, then spawn refuses DISK_BUDGET",
    ),
    (
        "build_budget_gb",
        "over this many GB of lane build folders drive trims their unlocked profiles",
    ),
    (
        "pipeline_cache_gb",
        "over this many GB of local-forge pipeline slots (`<cache>/<fleet>/slot-<n>`, a working copy with its build folder, one per run building at once) housekeeping (and `clean --yes`) trims the least recently used slots, each fleet's newest last; the old per-pipeline keys and build-folder slots always go, a running run's slot stays and is named with its size; drive's pipeline runs trim it too, before taking a slot and after, whenever the last total (which each run's slot growth updates) is over it",
    ),
    (
        "pipeline_cache_idle_days",
        "a pipeline cache slot unused this many days is removed whatever the cache's total, its fleet's newest included; a running run's slot stays",
    ),
    (
        "pipeline_cache_max_age_days",
        "a pipeline cache slot made longer ago than this many days is removed when idle, logged `slot-dropped`; the next run there starts from a clone or empty",
    ),
    (
        "disk_walk_minutes",
        "housekeeping walks the worktrees, the lane build folders and the pipeline cache to size them at most this often, and a pipeline run trims the cache only when its walk is due; between walks it only sweeps finished lanes' build folders and prunes kept run files",
    ),
    (
        "check_slots",
        "a fleet's warm working copies for its local-forge check and pipeline runs on one host; a run building here beyond them waits in `queued`, never an infra try (a fleet may set its own)",
    ),
    (
        "pipeline_keep_runs",
        "housekeeping (and `clean --yes`) removes pipeline runs' kept files past each fleet/pipeline's newest this many finished runs; running and queued runs keep theirs, logs always stay",
    ),
    (
        "pipeline_failed_keep_days",
        "a failed pipeline run's kept files stay this many days whatever `pipeline_keep_runs` is",
    ),
    (
        "stray_roots",
        "where `drover clean` looks for stray build folders and temp dirs",
    ),
    (
        "min_free_mem_gb",
        "spawn refuses MEM_LOW under this many GB of free + inactive memory; `[hosts.<n>]` may set its own",
    ),
    (
        "usage_reserve_pct",
        "drive starts no new lane on a login once a usage window shed reports is this percent used, nor while it draws paid extra usage unless the owner allowed it (LOGIN_NEEDED)",
    ),
    ("effort", "default reasoning effort for roles that set none"),
    (
        "ask_default_minutes",
        "a routine ask filed before #1813 unanswered this long takes its recommended option",
    ),
    (
        "promote_after_merges",
        "after this many merges into a fleet's integration branch since the last nudge, drover nudges a promotion to main (0 = off)",
    ),
    (
        "ask_expire_hours",
        "an ask no live lane waits on expires after this many hours",
    ),
    (
        "thread_resend_minutes",
        "a new-thread send repeating a request id this soon gets the thread it made",
    ),
    (
        "idle_reap_minutes",
        "a lane done or idle this long loses the processes its agent started",
    ),
    (
        "done_close_minutes",
        "a done lane handed off this long closes its session",
    ),
    (
        "idle_merged_minutes",
        "a merged or closed issue's idle lane has its pane closed after this long",
    ),
    ("transcript_days", "a lane's agent keeps its transcripts this many days"),
    (
        "sandbox_wait_days",
        "a `Legacy` repo's sessions (a root agent file, no `.agents/instructions.md`) load the harness's own files until its move PR lands or this many days pass since its move issue was filed; then they start sandboxed (remove-by: 2027-01-31)",
    ),
    (
        "pulse_days",
        "housekeeping drops the heartbeats (drive passes, kicks, lane states, push receipts) older than this many days from state.db, lane states to the archive",
    ),
    ("deny_commands", "commands the lane hook refuses (default: containers)"),
    (
        "fast_secs",
        "the fast job (`drive`) starts every fleet's pass every this many seconds",
    ),
    ("slow_secs", "the slow tick and the housekeeping job run every this many seconds; each housekeeping chore's budget"),
    ("form_categories", "the finding tags a `FAIL (form-only)` may carry"),
    (
        "form_rounds",
        "form-only FAILs per issue that don't count as a review round",
    ),
    (
        "max_pushes_per_pass",
        "push alerts `check` sends a pass before a summary",
    ),
    (
        "max_parallel_spawns",
        "concurrent detached spawn kicks on the main host (0: in the pass)",
    ),
    (
        "max_in_flight_total",
        "PRs in flight across every fleet before a first start is refused `IN_FLIGHT_CAP` (0: off)",
    ),
    (
        "fleet_priority",
        "fleets in the order drive starts their passes and hands out start and `max_in_flight_total` slots; unlisted fleets after",
    ),
    (
        "start_max",
        "lanes starting at once on a remote host that sets no `start_max`",
    ),
    (
        "fleet_start_max",
        "first starts one fleet runs at once on one host; a fleet at it holds back no other fleet",
    ),
    (
        "start_release",
        "a start frees its slot once its harness is up (`started`) or its prompt is confirmed (`confirmed`)",
    ),
    (
        "spawn_pending_max_secs",
        "a spawn marker older than this is stale",
    ),
    (
        "acp_start_minutes",
        "an ACP lane with no event back this long after its first turn is a failed start; a spawn waits this long for shed's `prompted` start phase, none is exit 4 named with the last phase; the runtime canary waits this long for its session",
    ),
    (
        "webhook_poll_minutes",
        "with GitHub webhooks on, the fast step re-reads PRs only this often",
    ),
    (
        "keychain_readers",
        "more Keychain readers up over 60 s alert `keychain-jammed`",
    ),
    ("reap_keychain_readers", "kill those stuck Keychain readers too"),
    (
        "respawn_max",
        "failed starts of an issue's role in the window before drive repairs its worktree and brief (RESPAWN_LOOP)",
    ),
    (
        "respawn_window_minutes",
        "the window `respawn_max` counts failed starts in",
    ),
    (
        "check_infra_tries",
        "a check or pipeline run's infrastructure errors (its checkout gone or not its tree, no heavy slot, a first timeout, a gate killed at its budget) before it is held and `checks-down` sent; a held run is queued again on a new drover build, `forge rerun`, after `start_hold_hours`, or after `ci_start_minutes` when a load-scaled kill held it",
    ),
    (
        "result_max_age_days",
        "a check part's passed result is reused on the same tree for this many days; an older one is deleted and the part runs again",
    ),
    (
        "sweep_hours",
        "the `cleanup` job asks for a sweep or cloud nightly dispatch of the integration head when the head moved and this long passed since the last one (0: off; per-fleet off: `[fleet.<n>] nightly = \"off\"` or `local_nightly = false`)",
    ),
    (
        "sweep_red_max",
        "red sweeps one open cleanup issue may stay open through before every other queued issue's first start is held `SWEEP_RED` and one alert sent; the hold ends when it merges or closes (0: never held)",
    ),
    (
        "explore_hours",
        "the `explore` job asks for one explore run on the host this long after its last ask, for the fleet whose last read is oldest (0: never asks)",
    ),
    (
        "explore_minutes",
        "`drover explore <fleet> run` explores the app with the pinned tool and the property pack this long after replaying the stored traces; each violation's shrink gets as long again",
    ),
    (
        "explore_ready_secs",
        "an explored app's `url` must answer 200 this soon after its `start`, or the run ends as not ready",
    ),
    (
        "explore_step_minutes",
        "an explore run's step is cut at this many minutes, and its recipe `build` and `seed` commands each; so are `drover explore <fleet> install`'s run card and each of its downloads",
    ),
    (
        "explore_items_max",
        "new or regression issues one read of an explore run files; the other waiting traces go first the next night, oldest first",
    ),
    (
        "explore_traces_max",
        "stored explore traces per fleet; past it the traces green longest are dropped first",
    ),
    (
        "runners_wait_minutes",
        "a part sent through runners (`check_on`, a step's `on`) waits this long for a build machine's slot before the main host runs it; the wait is off its budget",
    ),
    (
        "check_promote_heads",
        "a `check_on` host runs each PR head's check in shadow beside the main host until this many heads match it part for part, then its result decides; a red the main host's rerun turns green sends it back to shadow (0: trusted at once)",
    ),
    (
        "start_hold_hours",
        "a quiet hold after a failed repaired start is retried this often, else on an issue edit, a new build or the host back",
    ),
    (
        "wait_max_hours",
        "a lane's `turn waiting --on` whose target has not cleared this long becomes one owner card naming the target",
    ),
    (
        "base_red_hours",
        "the integration head red this long (since its first red head with no green head after it) is one `base-red-long` alert and owner card in the fleet's desk thread, naming the red parts, the PRs waiting as base red and a mutual base-red deadlock; 0: off",
    ),
    (
        "base_slow_noise_pct",
        "a check part red only for tests over the per-test budget is green when each of them took at most this many percent more than at the merge base (`base-slow`, logged once per base); a test slower than that still reds it",
    ),
    (
        "respawn_per_pass",
        "respawns a drive pass starts, each through admission (a fleet may set its own)",
    ),
    (
        "crash_wave_minutes",
        "3+ lanes of one host dying by an adapter crash within it are one `lane-wave`: respawned together, one alert",
    ),
    (
        "runtime_down_failures",
        "lanes on one host failing to start or ending without a push in the window before drive trips `runtime-down` there",
    ),
    (
        "runtime_down_minutes",
        "the window `runtime_down_failures` counts in",
    ),
    (
        "pass_max_secs",
        "a fleet's pass ends itself here, `pass-slow` naming its step; a lock held past 2 × it logs `pass-stuck` and is taken over",
    ),
    (
        "pass_idle_secs",
        "a fleet with an open issue, no new event, no PR or CI change and nothing due still gets a full pass after 75% to 100% of this, fixed by its name (a fleet with none waits for a change); `0`: every tick passes; at most `slow_secs` is used",
    ),
    (
        "drive_concurrency",
        "at most this many fleets' scheduled drive passes run at once on a host; the rest wait up to `pass_max_secs` for one, then leave for the next tick (`0`: no cap)",
    ),
    (
        "drive_passes_per_10m",
        "a fleet with more drive passes or kicks than this in 10 min alerts `drive-busy`, naming its most kicked issues",
    ),
    (
        "self_cpu_pct",
        "drover's own processes over this percent of one core on average over 10 min alert `self-cost` and file one issue on top of drover's own fleet's queue per episode",
    ),
    (
        "fetch_fresh_secs",
        "a fleet clone's fetch of refspecs fetched this recently, their refs there, is skipped; a fetch waiting on the clone's lock gets the one before it",
    ),
    (
        "ssh_connect_secs",
        "a mirror push over ssh gives up connecting after this long (`-oConnectTimeout`)",
    ),
    (
        "cpu_sample_secs",
        "a lane's CPU share in `top`, lane-hog and `HOST_BUSY` is the CPU time its processes used between two reads this far apart",
    ),
    (
        "shed_call_secs",
        "a call to this host's shed server with no answer this long (past a `wait`'s own timeout) fails instead of blocking",
    ),
    ("link_beat_secs", "the service's link, with no report due, marks itself heard this often while shed's events stream holds"),
    ("link_stale_secs", "no word from a host's link for this long: it reads not live, and each command polls the host itself"),
    ("link_retry_max_secs", "the longest wait before the service follows shed's events again after its stream dropped (1 s, doubling)"),
    ("link_poll_millis", "the least time between two reports of this host the service takes on lanes' state changes in shed's events"),
    ("link_sample_secs", "the service takes a whole report of this host this often, with no state change in shed's events"),
    ("link_down_minutes", "a host with lanes whose link is not live this long alerts `link-down`"),
    (
        "orphan_browser_minutes",
        "a headless browser root with parent pid 1 this old, naming no live lane's folder, is killed by `check` (`orphan-browser-reaped`)",
    ),
    ("db_busy_secs", "the SQLite busy timeout on state.db, in seconds"),
    (
        "db_retry_millis",
        "the pause between a new state.db's WAL switch retries, in milliseconds",
    ),
    (
        "wal_max_mb",
        "state.db-wal's bound: its journal_size_limit, Litestream's truncate threshold, and housekeeping truncates a bigger one (doctor warns past it)",
    ),
    (
        "events_keep_days",
        "a merged or closed issue quiet this many days has its events archived, but its ask rows, its ending and its mirror watch reds",
    ),
    (
        "runs_keep_days",
        "finished pipeline runs older than this many days are deleted, but each pipeline's newest",
    ),
    (
        "adhoc_keep_days",
        "ad-hoc `run-*` pipeline runs (`drover forge run`) older than this many days are deleted",
    ),
    (
        "notify_secs",
        "a notifier command or web push send is killed after this long",
    ),
    (
        "gate_check_minutes",
        "a done, premerge or gate check (a build or test run) or a `drover hold` command running this long at load per core 1 or under is killed; time waiting for a heavy slot is not counted, and the limit grows with the load per core it runs at",
    ),
    (
        "gate_check_max_minutes",
        "the hard cap on that limit, however high the load (0 = 3 × `gate_check_minutes`); a job's check (`drover integration` among them) is killed past it",
    ),
    (
        "gate_kill_factor",
        "a local check's gatekeeper gate is killed at its budget × this (at least `gate_kill_min_secs`), grown with the load per core it runs at like `gate_check_minutes`; time waiting for a heavy slot is not counted (a fleet may set its own)",
    ),
    (
        "gate_kill_min_secs",
        "the least a gate's kill limit is, however small its budget (a fleet may set its own)",
    ),
    (
        "gate_kill_max_secs",
        "the hard cap on a gate's kill limit, however high the load (0 = the `gate_check_max_minutes` cap; a fleet may set its own)",
    ),
    (
        "batch_settle_secs",
        "how long a batch merge waits for GitHub to call the next PR mergeable after the one before it landed",
    ),
    (
        "shed_read_millis",
        "how long drive's intake waits for shed's state changes",
    ),
    (
        "acp_judge_secs",
        "shed's judge denies a judged lane's tool call when `drover hook --acp` takes longer",
    ),
    (
        "acp_probe_seconds",
        "an agent's test run under shed's judge (before its first judged lane) gives up after this long",
    ),
    (
        "service_call_secs",
        "a call to the running service's socket times out after this long",
    ),
    (
        "disk_probe_secs",
        "a folder listing slower than this on a host over `min_cpu_idle` marks its disk as not answering",
    ),
    (
        "disk_hung_secs",
        "under `min_cpu_idle` a call waits this long for a slow folder listing, then the disk is not answering",
    ),
    (
        "disk_sick_secs",
        "a disk that let a call run out of time has its folders listed again, not trusted, this long; a listing that answers clears it",
    ),
    (
        "disk_trust_secs",
        "a folder that answered is trusted this long before it is probed again",
    ),
    (
        "lane_read_secs",
        "a lane worktree read slower than this skips the lane for the pass (`root-hung`)",
    ),
    (
        "guard_secs",
        "`turn done`'s UI check (`just guard`) runs this long at most; past it the turn ends and `ui-check` logs a timeout",
    ),
    (
        "poll_millis",
        "the pause between polls of a child process or disk probe",
    ),
    (
        "heavy_poll_millis",
        "a command waiting for a taken heavy slot looks at the line again after `poll_millis`, doubling each time up to this",
    ),
    (
        "hold_sample_secs",
        "`drover hold` at the front of the heavy line samples the host's admission this often, and a running gate check its host's load",
    ),
    ("tick_beat_secs", "a running tick writes `tick.beat` this often"),
    (
        "job_retry_millis",
        "a timer job launchd or systemd would not load is tried again after this, then twice it, 3 tries in all",
    ),
    (
        "orchestrator_idle_minutes",
        "an orchestrator whose thread is quiet this long closes on the next `check`",
    ),
    (
        "orchestrator_reply_minutes",
        "an owner message with no orchestrator reply this long gets a `no reply yet` row",
    ),
    (
        "orchestrator_hung_minutes",
        "an orchestrator `working` this long with no output, CPU or reply to an owner message has its turn cancelled and the message retyped; silent this long again, its session restarts",
    ),
    (
        "orchestrator_change_minutes",
        "an orchestrator's answer may not change one this long after it",
    ),
    (
        "ask_waiting_minutes",
        "an owner ask open this long alerts `ask-waiting`",
    ),
    (
        "kick_max_secs",
        "a kick running this long is ended by the next tick and logged `kick-killed` (a merge's: `gate_check_minutes`)",
    ),
    ("job_max", "issue jobs of one fleet running at once"),
    (
        "promise_passes",
        "drive passes a promise of each kind may stay open before `promise-missed` (default 2)",
    ),
    (
        "serve_shed_secs",
        "serve re-reads shed's lanes in the background this often",
    ),
    (
        "serve_host_secs",
        "serve re-samples this host's load in the background this often",
    ),
    (
        "serve_rebuild_secs",
        "a held screen whose only change is a background read, the board snapshot, a cache file or the clock is rebuilt at most this often; a new event rebuilds it at once",
    ),
    (
        "serve_handover_secs",
        "how long serve waits for a held port's serve to answer, hand over, or let go of the port (#1244), and a handover's successor to take over before it exits (#1930)",
    ),
    (
        "serve_stop_secs",
        "`check` waits this long for an extra serve on a port to exit after SIGTERM, then sends SIGKILL (#1980)",
    ),
    (
        "serve_mem_mb",
        "serve over this much RSS logs `serve-mem-high` once and hands over to a fresh copy of itself",
    ),
    (
        "slo_api_p95_ms",
        "`/api/v1` p95 over this many ms for `slo_api_minutes` alerts `slo-api` once",
    ),
    (
        "slo_api_minutes",
        "how long `/api/v1` p95 must stay over `slo_api_p95_ms` before `slo-api`",
    ),
    (
        "slo_idle_minutes",
        "no lane working this long while the queue has spawnable work breaches `slo-idle`",
    ),
    (
        "slo_tick_minutes",
        "a tick with no progress (no step or call) for this long breaches `slo-tick`; the next fast job stops it",
    ),
    (
        "slo_pass_minutes",
        "no finished pass of a fleet for this long stops that fleet's pass (never another's) and shows on the board's drive-health line",
    ),
    (
        "stall_restart_hours",
        "an issue with no push, verdict or lane event and no named wait this long restarts once (a load wait moves host); again: a stuck card (a fleet may set its own)",
    ),
    (
        "self_update_wait_minutes",
        "a head with no release build this long alerts `self-update-waiting`",
    ),
    ("self_update_stage_secs", "one host's download and gate of a release build"),
    ("act_minutes", "a flow row drive owns must have acted within this long (#1649)"),
    (
        "escalate_minutes",
        "#3045: a routed lane ask, routed needs-human card or flow row unanswered this long wakes its desk thread once more with a reminder; it never goes to the owner",
    ),
    ("start_minutes", "a flow row's check lane that ended with no verdict gets this long (#1649)"),
    ("check_quiet_minutes", "a flow row's quiet check lane gets this long (#1649)"),
    (
        "host_wait_minutes",
        "a flow row's loaded host, or one refusing every start, gets this long (#1649)",
    ),
    ("card_ttl_minutes", "a flow row's run card waits this long for approval (#1649)"),
    (
        "stale_lock_minutes",
        "a git lock in a lane's worktree older than this, with no live git there, is removed before spawn (#1932)",
    ),
    (
        "backup_call_minutes",
        "one backup upload or download call to the bucket",
    ),
    ("backup_quick_secs", "one bucket listing or delete call"),
    ("backup_age_minutes", "one `age` encrypt or decrypt of a snapshot"),
    ("backup_restore_minutes", "one `litestream restore` of the state database"),
    ("backup_vacuum_secs", "the snapshot's `VACUUM INTO` waits this long on a busy state database"),
    ("mirror_call_secs", "one mirror `ls-remote` or leak check, at most"),
    (
        "mirror_push_secs",
        "one `git push` to a mirror, at most (big enough for a first push of the whole history); the mirror step and `drover mirror push` run it, never a drive pass",
    ),
    (
        "mirror_ci_poll_secs",
        "#2850: how often `tick` starts `drover mirror watch` to read each watched mirror's CI (`0`: off); one CI call waits `mirror_call_secs`",
    ),
    (
        "desk_triage_cap",
        "#3045: desk extensions on one stuck issue before the desk must file its root-cause issue (`drover issue new` in its thread) or close it as moot to extend again (`ROOT_CAUSE`; never an owner card; 0 = off)",
    ),
    (
        "release_wait_secs",
        "a `drover release` subcommand with `--wait` polls this many seconds for the bump PR to land, promote and tag before timing out",
    ),
    (
        "pause_kill_minutes",
        "live lane panes on a paused fleet have dirty or unpushed work snapshotted to `wip/` and their panes closed after this long, keeping worktrees and issue state for `drover resume` (0 = off)",
    ),
    (
        "paused_reclaim_days",
        "housekeeping's `budget` chore removes the build folders of a paused fleet's lanes no busy session holds once it has been paused longer than this many days (since its last `pause`, else the worktree's mtime), keeping worktrees, branches and issue state for `drover resume` (0 = off)",
    ),
];
