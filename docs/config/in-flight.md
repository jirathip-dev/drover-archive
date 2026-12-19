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

## Inspect and recover a full queue

A slot can represent work without a PR, an open PR without a live lane, or a reserved start.
Use `drover recovery plan example` to see which issues hold the slots, which lanes are live, the
cached open PR numbers and heads, and the outstanding blockers. The example fleet name is
`example`. Add `--json` to get the same report for an agent. Missing session information is
unknown. The PR information comes from the local cache. Refresh it with `drover pr example 17`
and verify the branch head before taking action. The report makes no queue changes.

If queued PR #17 holds the last slot but needs #12 first, #12 can pass the cap just as it can
for a running lane. Removing #17 from the queue removes this exception. The scheduler still
checks pauses, reservations, dependency order, host admission and serial limits.

To enable automatic recovery on one fleet, set `auto_recovery = true` in its existing
`[fleet.example]` section. The default is off. This setting and `auto_bundle` are independent.

- Two or more occupied issues in fix or review must each have consecutive FAIL verdicts on
  at least two distinct commits. A repeated report for one commit counts once. A pass or a
  form-only verdict breaks a streak.
- Drover holds ordinary first starts while those issues drain. Existing slot holders, fixes,
  reviews, sweep cleanup and qualifying dependencies keep their usual paths. No process is
  cancelled, no admission limit is raised and no review is carried to a new commit.
- `drover recovery status example` reports the current mode. The next admission decision
  restores normal intake when fewer than two qualifying issues remain. Disable the option to
  stop automatic throttling. Neither action resumes a paused fleet or clears an owner batch.

The plan proposes issues with known open PR heads for inspection. Check that they share a
cause before asking the owner to consolidate them. The plan never approves a wave. See
[the recovery procedure](../lanes/drive.md#recover-a-congested-fleet) for manual batches.
