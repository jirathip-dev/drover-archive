# In-flight cap (#1129)

`max_in_flight = N` in `[fleet.<n>]` caps the fleet's PRs in flight (an issue in impl, fix, review, verify or ready,
or one held with an open PR); unset is 8, `0` is off. At the cap drive starts no new issue but keeps reviewing, fixing
and merging; `drover spawn` of a new issue is refused `IN_FLIGHT_CAP` unless `--force`. A start drive admitted holds a
slot until its lane comes or `spawn_pending_max_secs` passes; the refusal names the issues with a lane or a PR, and
counts those starting. Drive gives the free slots to the queue in order; the kicks it launched count no cap again.
#3237: a start of an issue that already counts (one held or adopted with an open PR) takes no new slot, so it is
never held `IN_FLIGHT_CAP`, by the fleet cap or the total; drive, `spawn` and the plan share that rule.
#3366: a start that frees a stuck slot is never held `IN_FLIGHT_CAP` either: the sweep's open cleanup issue
(`SWEEP_RED` holds every other first start) and a queued issue an in-flight issue waits on (`turn waiting --on #N`, or
`queue block --on N`). `queue::past_cap` is the one decision drive, `spawn`, the plan, `status` and `waiting` share; the
start logs `cap-passed` with its reason and its `waiting` row says `started past the in-flight cap: <why>`. An issue
taken off the queue (`queue rm`) with an open PR and no lane holds no slot; `waiting` shows it held off the queue. A
queued issue with an open PR and no lane is started as a review when its head has no verdict.

## One total for all fleets (#1801)

`[limits] max_in_flight_total = N` counts PRs in flight the same way across every fleet; default 6, `0` is off. The
per-fleet cap still applies and the stricter wins. A first start while the total is full is refused `IN_FLIGHT_CAP`,
naming the total and the issues by fleet; fix, update, review and verify rounds are never held, and nothing is killed
when over it. `[limits] fleet_priority = ["web", "api"]` orders who gets a freed slot: the first listed fleet
with a startable issue; unlisted fleets come after, each fleet's next start by its turn, then when it was added. The
same rank (#2219, `schedule::plan`) hands out start slots and orders drive's fleet passes; a merged or closed PR holds
no slot, even while its issue still reads `ready`. `drover status` and
`waiting` show `in flight N/6` once.
