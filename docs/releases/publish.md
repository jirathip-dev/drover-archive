## Public release asset mirroring (`publish_releases = true`)

By default, a mirror carries git refs only (`publish_releases = false`). A `v*` tag reaches it like any other ref
(fast-forward only, the leak check first). A public mirror gets no other tag (`build-*` markers stay home) unless it
is a release: the fleet's `release = "mirror"` tag, or a tag with a local release to publish here (#3051); and a mirror's own CI can build its own release page without drover calling
the mirror's release API.

For `release = "local"` fleets that build and Developer ID sign binaries locally on the main host, set
`publish_releases = true` on a GitHub `[[fleet.<fleet>.mirror]]` so public users get GitHub Releases with the signed
assets while signing certificates never leave the main host:

1. `release` / `release-tag` builds, signs, and writes `dist/*` and `SHA256SUMS` to
   `<forge_path's parent>/releases/<fleet>/<tag>/`, creates the git tag, and starts a mirror step.
2. After `mirror step` / `drover mirror push` pushes the tag to a GitHub mirror with `publish_releases = true`:
   - When `public = true`, drover runs the `PUBLIC_LEAK` hygiene check on the tag name, tag/release notes, and asset
     names first; any hit refuses publishing and logs a passive `release-mirror-failed` event (`code = "PUBLIC_LEAK"`).
   - Otherwise drover publishes idempotently using `gh release create <tag> <files...> --repo <owner/repo> --title <tag>
     --notes <notes>` (passing `--prerelease` for `build-staging-*` tags). If the GitHub Release already exists, it
     uploads any missing assets with `gh release upload ... --clobber` or skips when all assets are already present.
   - Uses the mirror's `key = "secret:<NAME>"` via `GH_TOKEN` when set on an HTTPS mirror, else the host's `gh` login.
   - Logs a passive `release-mirrored` event (`mirror`, `tag`, `assets`, `url`) on success, or `release-mirror-failed` on
     failure without blocking or rolling back the local release (retried idempotently on the next mirror step or
     `drover mirror push`).
3. A release staged after its tag already reached the mirror counts as behind (#3148): the timer's tick starts the
   mirror step for it with no ref moved, and `drover mirror status <fleet>` lists it as a `release <tag>` row,
   `behind`, until the mirror logs `release-mirrored` for it. A release held by `PUBLIC_LEAK` does not restart the step.

`drover mirror status <fleet>` and `drover release <fleet> status` show each fleet's configured `release` target (and
`release_runner` when set) and which mirrors have `publish_releases = true`.
