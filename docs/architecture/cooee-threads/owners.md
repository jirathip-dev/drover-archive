# cooee-threads: who owns each current function (#1571)

Read on staging `fd81ef5c3`, D1 included. **keep**: stays where it is. **delete**: goes in the slice named. Nothing
moves into cooee: a client brings its own chat; it takes no drover code. Since the owner's 2026-11-30 decision drover
keeps its threads for good, so its thread store, engine, screens, the `thread` verbs and `drover chat` stay; D4
(#1773) and D6 (#1775) are closed.

## `crates/core/src/orchestrator.rs` (1,369 lines) and its two files

| Functions | Verdict | Where, or why |
|---|---|---|
| `is_role`, `by`, `acting`, `actor` | keep | who runs a command; a judge lane is `is_role` too (#1609) |
| `DEFAULT`, `name`, `label`, `id_of`, `name_of` | keep | the seat's name on labels and `drover why` |
| `role`, `models`, `set`, `save` | keep | the orchestrator role and its `[config]` sheet; the judge reads it (#1609) |
| `brief::chat`, `brief::standing` | keep | the profile's brief, for a client chat and the judge |
| `brief::thread` | keep | the brief of a drover thread |
| `chat::Seat`, `ids`, `seat`, `ChatProfile`, `hidden`, `profiles`, `profile`, `chat::started` | keep | the profiles a client loads (#1057) |
| `link_of`, `attached`, `hold`, `attach`, `detach` | keep | a client chat's attach; D2 takes `all`, `none` and adds the CLI; D3 adopts a drover thread id |
| `SCANS`, `WALKS`, `of`, `find`, `fleet_of` | keep | the registry over attached chats and drover threads, for `secret`, `propose`, `lib`'s ask |
| `threads`, `title`, `archived`, `is_id` | keep | thread ids, titles and the archived mark |
| `route`, `lane_ask`, `route_row` (in `thread/route.rs`) | keep | a lane ask's routing; #1813 sends a lane's owner ask straight to the owner |
| `routed_to`, `to_owner`, `flow`, `tell` (in `thread/route.rs`) | keep | rows; `tell` only logs for an attached chat (D2) |
| `lane_of` | keep | a row's lane |
| `handoff`, `send`, `forwards`, `forwarded`, `handoff_text` | keep | a handoff row to a chat or to `desk` (#1610) |
| `land` | delete, #1610 | the handoff pick goes; [move] re-targets |
| `new`, `new_with`, `resent`, `make`, `assign`, `title_ok`, `retitle`, `archive` | keep | opening, titling and archiving drover threads |
| `files_ok`, `upload`, `dir`, `inside`, `file`, `copy_in` | keep | thread uploads |
| `reply`, `say`, `post` | keep | the agent's and the owner's messages in a drover thread |
| `items`, `render`, `link`, `text_ok`, `log` | keep | a drover thread's conversation |
| `unread`, `mark_read`, `show`, `ls` | keep | `thread show|ls` and the read mark |
| `deliver`, `once`, `START_SECS`, `acp`, `start`, `started`, `uuid`, `close`, `end`, `stop`, `hung` | keep | the engine of drover's threads; D2 guards `deliver` so it never touches a chat a client runs (#1598) |
| `sleep_idle`, `signed_out`, `silence`, `held`, `pending`, `human`, `since` | keep | idle sleep, sign-in line, rate-limit hold, no-reply line |
| `defaults`, `on`, `thread_role`, `harness_models`, `pick`, `picked`, `chat` | keep | a thread's model, effort and harness pick and `[chat]` |
| `LATER`, `deferred` | keep | deliveries after a request |

## `crates/server/src/serve/chat.rs` (1,326 lines)

| Functions | Verdict | Where, or why |
|---|---|---|
| `owner_card`, the two `pub` card fns, `msg_card`, `ask_body`, `config_body`, `secret_body`, `run_body`, `run_card`, `options`, `note`, `card`, `act_button`, `ask`, `change`, `link`, `open_ask`, `choosing` | keep | a row's block, drawn by the board, the page and a client; `options` puts the recommended one first |
| `msg_body`, `or`, `files_of`, `ext`, `state`, `waiting` | keep | a thread message's body and its files |
| `page`, `older`, `thread`, `row`, `tab`, `figure`, `row_block`, `list_screen`, `thread_screen`, `composer`, `composer_chips` | keep | the page's thread list, thread screen and `chat` tab |
| `post`, `qid`, `qfiles`, `queued`, `unqueue`, `flush`, `chip`, `chips`, `first`, `new_screen`, `file`, `stop`, `deliver` | keep | the composer, its queue, chips, [New], files and stop |

## `crates/chat/src/threads.rs` (363 lines) and `threads/view.rs` (500)

| Items | Verdict | Where, or why |
|---|---|---|
| everything | keep | the Threads tab |
| `lib.rs`'s `Open::Threads`, `Tab`, the tab switch | keep | the Board and Threads tabs; `drover board` and `drover chat` run them |

## Outside the three files

| Code | Verdict |
|---|---|
| `drover thread new|title|reply|archive|restore|say|show|ls` | keep |
| `drover thread handoff` | keep: a handoff row (#1610) |
| `drover chat` | keep: the terminal's Threads tab |
| `POST /api/v1/orchestrator-attach`, `-detach` | keep |
| `GET` and `POST /api/v1/chat`, the `chat-about` op | keep |
| `crates/core/src/webpush.rs`, `/push/*`, the VAPID key, the subscriptions, `drover push test`, `[[notify]] type = "webpush"` | keep where it is (D6 closed) |
| `crates/core/src/devices.rs` | keep where it is (D6 closed) |
| `crates/core/src/events.rs` `[[notify]]` | keep |
| `crates/core/src/check.rs` `alerts-off`, `doctor.rs` and `timer.rs` subscription lines | keep |
| `crates/server/src/serve/device.rs` | keep in drover-server: it serves the scene to a companion device (#1497) |
| `crates/server/src/cooee.rs` | keep: `GET /cooee/profiles`, `POST /cooee/thread-started`, listed in the manifest (D5) |
| `cooee-plugin.toml` | keep, generated from the manifest (D5) |
| `roles/orchestrator/role.md`, `chat.md` | keep: the rulebook; #1609 adds `judge.md` |
| `roles/orchestrator/thread.md` | keep |
| `[limits]` keys of the engine (idle sleep, hold, silence) | keep; #1609 adds `judge_minutes`, `judge_max` |
