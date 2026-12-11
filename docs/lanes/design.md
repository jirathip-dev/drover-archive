# Design and architect (#412, #730)

Two roles run before impl, started by the owner, an orchestrator thread or drive, on the main host only. Neither writes
product code; the owner approves, revises (a note in the next brief) or rejects their pushed work, and impl starts
only after approve.

- `design` (UI, `queue add N --design`): the medium the issue asks for. By default HTML mockups on the repo's own
  design system in `docs/design/<slug>/`; an issue naming SwiftUI views in a design path (`apple/design/<slug>/`) gets
  preview-only views and fixtures there (#868), and the hook keeps the lane's edits to `docs/design/` and those paths.
  A PNG of each page or view at the sizes the issue asks for (default 1440 and 390 wide; iPhone and Mac frames for
  native) and a README mapping each PNG to the decision it shows; at most 3 pages unless the issue asks for variants.
  #873: a repo in another medium sets it once in `.drover/design.md` (`medium:`, `folder:`, `render:`, `sizes:`,
  `clip: yes` for a short gif or mp4 beside the images, `tools:` host tags); the issue's own design path overrides it.
  The lane writes only under that folder, and a tool the main host lacks ends its turn `blocked` before it starts.
- Renders (#2176): at handoff drover moves every file in the design folder but its `README.md` (an architect's
  rendered images too) to `<issue>-<slug>/` on the repo's `design` branch: an orphan branch, never merged, never
  deleted by `drover clean` or `wip prune`. A rejected push fetches, builds on the new tip and retries; never a force
  push. One commit on the issue branch removes them and adds a `## Renders` link to that folder at the pushed sha, so
  only the README lands. A revise or a superseded redo updates the same folder. The ask links it, approve records
  its `design` sha, and the impl, rev and verify briefs name the folder and sha; rev blocks a PR that adds renders
  under `docs/design/`. The lane hook lets only a design or architect lane push to `design`, fast-forward only.
- Handoff (#2662): drover hands off only a head the lane's own `drover turn done` named, never a wip snapshot. A
  newer `turn done` while the ask is open files a new ask at that head and closes the old one `closed: superseded`.
  The ask's previews are the images in its folder on `design` at its sha, so a round that adds no renders still
  shows the folder's.
- Hand-off retry (#2783): a `turn done` at the lane's pushed head is a finished turn. A hand-off that fails or times
  out is retried each pass (one left half-way, its renders commit made, resumes from that commit); the lane is never
  respawned and no card is filed, and `drover waiting` shows `waits on: design hand-off`. Still failing
  `escalate_minutes` after the `turn done`, it raises one `handoff-failed` alert naming the error.
- `architect` (`[fleet.<n>.role.architect]`, `queue add N --architect`, `queue set N architect on|off`): in
  `docs/architecture/<slug>/` an ADR (question, options, decision, consequences), the data shapes as types or a
  schema, the module boundaries (which module may call which), a statechart where state matters and the callers'
  usage sketched first. With both marks the architect runs first, then the design, then impl. Every later lane's brief
  links the approved ADR; rev checks the diff against it. A shed lane's role label is `architect`.
