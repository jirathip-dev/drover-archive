# Monitoring

- `drover hosts` prints the main host: on or off, its tags, CPU idle, memory, disk, and its lanes.
- `drover status` gets a `HOST` column once fleet.toml has `[hosts]`; #609: it shows a live lane's `where`
  (`mini · shed`, docs/serve.md), as `board` and `waiting` do.
- `GET /api/v1/host`'s `hosts` has the main host's card (#234): cpu idle, swap-out, memory, disk, top memory, lanes
  and tags, the state and why its dot is amber or red in its head.
- #1654: the host's frame carries its own load sample (percent of its CPUs idle, memory pressure). The host is `loaded`
  only by its own sample. `drover waiting --flow` prints, under each issue's line, its flow state, each fact's value with its
  evidence, and the table row (`docs/flow.md`) that condition matches. Intake logs `verdict-seen` once per new
  `verdict.md` a frame brings; `drover verdict` logs `verdict-refused` (code, head, why) for a file it refuses.
- #938: a runtime breaker on the host. `[limits] runtime_down_failures` (5) lanes there failing to start or ending
  without a push within `runtime_down_minutes` (30) make drive log one `runtime-down` (host, count, a sample reason;
  one alert). While it is open a spawn there is refused `RUNTIME_DOWN`, those lanes show `runtime down on <host> since
  <HH:MM> UTC` in `status` and `waiting`, and drive neither respawns them nor parks them needs-human. Each slow pass
  runs one canary there (a throwaway shed session echoing a computed word);
  once it passes drive logs `runtime-up`, the held issues' earlier respawns stop counting, and spawns resume paced by
  `max_parallel_spawns`.
- History (#234, #1669): the main host's card reads 24 h of shed's `machine.stats` history, a sample a minute,
  at most one read a minute (kept between reads in `<state dir>/host-stats.json`); drover writes no history file of
  its own. Its lanes line counts the lanes drover's log had open at each sample. Each card row carries its 24 h
  series for a sparkline. Downsampling keeps the worst row of each bucket (the max; free space the min), so a peak
  is never hidden. Drover's own CPU, for the `self-cost` watchdog, is kept 10 minutes in
  `<state dir>/own-cpu.jsonl` by the fast step's sample.
- Each lane row shows its host name.
