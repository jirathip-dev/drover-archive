# Backup: state.db off-site (slice 1 step 6b)

drover keeps two off-site copies of state.db in one Cloudflare R2 bucket:

- **Stream** (`stream/`): Litestream v0.5.19 or later replicates every write with a 1-minute sync. The objects are
  encrypted at rest with R2 SSE-C (`sse-customer-key`). `drover backup stream` supervises it as the
  `dev.drover.backup` job. Litestream is a separate binary and is never linked into drover.
- **Snapshots** (`snapshots/daily/`, plus `snapshots/weekly/`): the housekeeping job's `backup` chore takes one
  nightly. Each is an online copy (`VACUUM INTO`), gzipped and encrypted with `age` to `age_recipient`. A week runs
  Monday 00:00 to Sunday 24:00 UTC, the same clock as the snapshot names; the week's first snapshot is also its
  weekly, so each week keeps exactly one. The newest `keep_daily` (7) and `keep_weekly` (4) are kept;
  `keep_weekly = 0` takes no weekly and deletes the old ones. Only the age **public** key is on the mini.

With no `[backup]` table nothing runs, and `drover doctor` says `backup — off`.

## Config

```toml
[backup]
bucket = "drover-state"
endpoint = "https://<account-id>.r2.cloudflarestorage.com"
access_key = "secret:R2_ACCESS_KEY_ID"
secret_key = "secret:R2_SECRET_ACCESS_KEY"
sse_c_key = "secret:R2_SSEC_KEY"
age_recipient = "age1…"
sync_interval = "1m"
keep_daily = 7
keep_weekly = 4
```

`secret:<NAME>` is a 0600 file in drover's config folder, under `secrets/<NAME>`, like every other drover secret.
drover holds no Keychain store (#707). A key never goes in fleet.toml, and config loading refuses one.

No secret value ever goes in argv, a written file, the job's plist, an event, a log line or an error:

- Litestream gets the keys through its environment only. A shell reads them on stdin and then execs `litestream`.
- curl gets them through `-K -` on stdin.
- An R2 error that echoes a key is shown with the key replaced by `***`.

## Setting it up (owner)

1. In R2, create the bucket. Make an API token with Object Read & Write on that bucket only. You get an access key
   id and a secret.
2. Make the SSE-C key: `openssl rand -base64 32`. Without this exact key the stream cannot be read back.
3. Make the age key pair **off the mini**: `age-keygen -o drover-backup.key`. Put the printed `age1…` public key
   in `age_recipient`. Keep the private key file in the password manager, with an offline copy. It must never live
   on the mini.
4. Store the R2 key id, the R2 secret and the SSE-C key **in the password manager too**. A dead disk takes the
   mini's copies with it, and the stream cannot be restored without them.
5. Enter the three secrets on the mini. Use `drover secret request <thread> R2_SSEC_KEY --why …` (and the same for
   the other two), or write each file 0600 by hand.
6. Install the tools: `brew install litestream age`. `drover doctor` reports Litestream missing or older than
   v0.5.19, and age missing, or older than v1.3.0 when `age_recipient` is a post-quantum `age1pq1…` key.
7. Add `[backup]` to fleet.toml (a config card), then run `drover backup install`. It writes the Litestream config
   to `backup/litestream.yml` in drover's config folder and loads `dev.drover.backup`.
8. Run `drover backup snapshot`, `drover backup test` and `drover backup status`.

## Checks

- `drover backup status` shows the stream's last upload, the last snapshot's age, size, key and sha256, the last
  restore test and the kept snapshots.
- `drover check` alerts `backup-stale` once when the backup goes stale. Stale means the stream has had no upload
  for 10 min while state.db was written, or there has been no snapshot in 26 h. It logs `backup-fresh` once the
  backup recovers. `drover doctor` shows the same condition as an ✗. The stream check pages through the whole listing
  of `stream/` and takes the newest upload; each request gives up after 15 s (5 s to connect). If R2 does not answer, the stream is unknown, not
  stale: nothing is raised and an open `backup-stale` stays open. `drover backup status` shows "R2 unreachable".
- The weekly restore test (from the housekeeping job, or `drover backup test`) does four things. It restores the
  stream to a temp file with `litestream restore` and runs `PRAGMA integrity_check` on it. It checks that the
  copy's events row count is near the live one. It then downloads the newest daily and the newest weekly snapshot
  and checks that each sha256 is the one `backup-snapshot` logged (with `keep_weekly = 0` it says there is no
  weekly). Decrypting needs the age private key, which never lives on the host, so the test proves the bytes, not
  the decryption. The test logs `backup-restore-ok` or `backup-restore-failed`.
- Failures alert once per state. `backup-snapshot-failed` and `backup-restore-failed` are logged on every try,
  but pushed only when they start failing. The first success after that pushes `backup-snapshot-ok` or
  `backup-restore-ok`.

To stop streaming, run `launchctl bootout gui/$(id -u)/dev.drover.backup`, then
`kill "$(cat ~/.local/state/drover/backup.pid)"`. Litestream runs in its own process group, so stopping the job alone
does not stop it; the job writes its pid to `backup.pid` and stops that one before it starts another.

## Runbook: the mini's disk is dead

You need the password manager entries (the R2 key id and secret, the SSE-C key) and the age private key file.

1. On the new or repaired host, install drover (docs/setup.md), `brew install litestream age`, and put back
   fleet.toml with its `[backup]` table.
2. Write the three secrets as 0600 files from the password manager, without echoing them:

   ```sh
   mkdir -p ~/.config/drover/secrets
   for n in R2_ACCESS_KEY_ID R2_SECRET_ACCESS_KEY R2_SSEC_KEY; do
     (umask 077; printf '%s: ' "$n"; read -rs v; printf '%s' "$v" > ~/.config/drover/secrets/$n; unset v; echo)
   done
   ```

3. Restore a copy. It never goes to the live path: `backup restore` refuses state.db and its `-wal` and `-shm`.
   - From the stream (newest, at most about a minute old):
     `drover backup restore --from stream --to ~/restore/state.db`
   - If the stream will not restore, use the newest snapshot instead. Bring the age private key on removable media
     and point `--identity` at it, for example
     `drover backup restore --from snapshot --identity /Volumes/KEY/drover-backup.key --to ~/restore/state.db`.
     Unmount the media afterwards; the private key must not stay on the host. Add `--key <key>` to pick an older
     snapshot from `drover backup status`.

   Each restore runs `PRAGMA integrity_check` on the copy and prints its events count.
4. Swap the copy in with nothing running. Run `drover timer remove`. Delete any `state.db`, `state.db-wal` and
   `state.db-shm` left in `~/.local/state/drover/`, then move the restored file there as `state.db`.
5. Run `drover timer install`, then `drover backup install`, then `drover doctor` and `drover backup status`.
   Streaming resumes from the restored copy.
