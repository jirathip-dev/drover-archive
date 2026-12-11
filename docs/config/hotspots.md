# Hotspots (#889)

`drover hotspots [FLEET]` (every fleet when none is named) lists the files 1 in 20 of the merged PRs (at least 5)
touched in the last 14 days on the integration branch; a merge touching more than 40 files is a sweep and not counted
(#1147), and the report's header says how many were skipped, any language, each with the distinct PR pairs it was predicted to conflict in
(#973: pairs, not one per push) and the update rounds of the issues that touched it (drover's log, every fleet on the
same repo). A file no longer at the integration tip, or one `.drover/arch.toml` lists frozen, generated or shared, is
left out. So is a file an approved hotspots issue still covers (#2365): an issue of the same repo titled `hotspots:`
whose architect stage was approved, whose report table lists the file, and which is still open or has an open slice (an
issue blocked on it, a child of an epic under it or under such a slice). The header prints one
`covered by #N: <k> files: ...` line per covering issue; once it and every slice have closed, its files count again,
but only merges after their last ruling (#2371). A file's last ruling is the latest approval of the architect stage,
or merge of the own PR, of a same-repo `hotspots:` issue whose report table lists it; an uncovered file counts only
merged PRs in the window after that time (no ruling: every one in the window), so one that falls under the bar only
for this rule is not listed and does not set the exit code.
It keeps the uncovered list in the state folder as `hotspots-<fleet>.json` (the hot files serial groups and
conflict prediction read) and exits 1 with any uncovered hot file; every hot file covered exits 0, so the job files nothing. It is the check of the built-in `hotspots` job
([jobs.md](jobs.md)): `drover tick` runs it daily and, with any hot file, files `hotspots: <fleet> week of <monday>`
with the list and queues it `--architect`; `[fleet.<n>.job.hotspots] every = "off"` opts a fleet out.
