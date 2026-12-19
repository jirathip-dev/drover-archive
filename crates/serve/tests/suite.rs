#[macro_use]
#[path = "common/mod.rs"]
mod common;
#[path = "abandoned_child.rs"]
mod abandoned_child;
#[path = "access.rs"]
mod access;
#[path = "action_ids.rs"]
mod action_ids;
#[path = "adapter_death.rs"]
mod adapter_death;
#[path = "admission.rs"]
mod admission;
#[path = "agent_time.rs"]
mod agent_time;
#[path = "amendments.rs"]
mod amendments;
#[path = "answer_delivery.rs"]
mod answer_delivery;
#[path = "api_v1.rs"]
mod api_v1;
#[path = "api_v1_contract.rs"]
mod api_v1_contract;
#[path = "api_v1_ops.rs"]
mod api_v1_ops;
#[path = "arch_check.rs"]
mod arch_check;
#[path = "ask_endings.rs"]
mod ask_endings;
#[path = "ask_ids.rs"]
mod ask_ids;
#[path = "ask_scale.rs"]
mod ask_scale;
#[path = "asks.rs"]
mod asks;
#[path = "assert_time.rs"]
mod assert_time;
#[path = "autonomy.rs"]
mod autonomy;
#[path = "backlog.rs"]
mod backlog;
#[path = "backup.rs"]
mod backup;
#[path = "baseline.rs"]
mod baseline;
#[path = "batch.rs"]
mod batch;
#[path = "blocked_respawn.rs"]
mod blocked_respawn;
#[path = "blocks_pins.rs"]
mod blocks_pins;
#[path = "board_errors.rs"]
mod board_errors;
#[path = "board_fresh.rs"]
mod board_fresh;
#[path = "board_style.rs"]
mod board_style;
#[path = "board_tui.rs"]
mod board_tui;
#[path = "brief_golden.rs"]
mod brief_golden;
#[path = "card_send_to_desk.rs"]
mod card_send_to_desk;
#[path = "chat_index.rs"]
mod chat_index;
#[path = "chat_pick.rs"]
mod chat_pick;
#[path = "chat_scale.rs"]
mod chat_scale;
#[path = "chat_tab.rs"]
mod chat_tab;
#[path = "chat_tui.rs"]
mod chat_tui;
#[path = "check_clean.rs"]
mod check_clean;
#[path = "ci_split.rs"]
mod ci_split;
#[path = "ci_stuck.rs"]
mod ci_stuck;
#[path = "ci_templates.rs"]
mod ci_templates;
#[path = "clean_settled.rs"]
mod clean_settled;
#[path = "clone_heal.rs"]
mod clone_heal;
#[path = "code_size.rs"]
mod code_size;
#[path = "commit_status.rs"]
mod commit_status;
#[path = "compact.rs"]
mod compact;
#[path = "compaction.rs"]
mod compaction;
#[path = "config_api.rs"]
mod config_api;
#[path = "config_card.rs"]
mod config_card;
#[path = "config_invalid.rs"]
mod config_invalid;
#[path = "contract_v1.rs"]
mod contract_v1;
#[path = "demo_export.rs"]
mod demo_export;
#[path = "deps.rs"]
mod deps;
#[path = "design_orphan.rs"]
mod design_orphan;
#[path = "design_stage.rs"]
mod design_stage;
#[path = "desk_code.rs"]
mod desk_code;
#[path = "desk_issues.rs"]
mod desk_issues;
#[path = "desk_layouts.rs"]
mod desk_layouts;
#[path = "desk_layouts_actions.rs"]
mod desk_layouts_actions;
#[path = "desk_layouts_webkit.rs"]
mod desk_layouts_webkit;
#[path = "desk_ops.rs"]
mod desk_ops;
#[path = "desk_play.rs"]
mod desk_play;
#[path = "desk_routing.rs"]
mod desk_routing;
#[path = "desk_shell.rs"]
mod desk_shell;
#[path = "desk_stream.rs"]
mod desk_stream;
#[path = "desk_wave2.rs"]
mod desk_wave2;
#[path = "desk_writes.rs"]
mod desk_writes;
#[path = "diagram.rs"]
mod diagram;
#[path = "digest.rs"]
mod digest;
#[path = "disk.rs"]
mod disk;
#[path = "doctor.rs"]
mod doctor;
#[path = "doctor_speed.rs"]
mod doctor_speed;
#[path = "local/dogfood.rs"]
mod dogfood;
#[path = "done_close.rs"]
mod done_close;
#[path = "done_gate.rs"]
mod done_gate;
#[path = "drive.rs"]
mod drive;
#[path = "drive_due.rs"]
mod drive_due;
#[path = "drive_jobs.rs"]
mod drive_jobs;
#[path = "drive_kicks.rs"]
mod drive_kicks;
#[path = "drive_loops.rs"]
mod drive_loops;
#[path = "drive_sim.rs"]
mod drive_sim;
#[path = "edge_door.rs"]
mod edge_door;
#[path = "empty_env.rs"]
mod empty_env;
#[path = "epics.rs"]
mod epics;
#[path = "events_log.rs"]
mod events_log;
#[path = "events_tab.rs"]
mod events_tab;
#[path = "explore.rs"]
mod explore;
#[path = "explore_job.rs"]
mod explore_job;
#[path = "explore_swift.rs"]
mod explore_swift;
#[path = "extend_ask.rs"]
mod extend_ask;
#[path = "faults.rs"]
mod faults;
#[path = "fleet_cards.rs"]
mod fleet_cards;
#[path = "fleet_notify.rs"]
mod fleet_notify;
#[path = "fleet_rename.rs"]
mod fleet_rename;
#[path = "flow_facts.rs"]
mod flow_facts;
#[path = "flow_shadow.rs"]
mod flow_shadow;
#[path = "flow_table.rs"]
mod flow_table;
#[path = "form_only.rs"]
mod form_only;
#[path = "gate_clock.rs"]
mod gate_clock;
#[path = "gate_unit.rs"]
mod gate_unit;
#[path = "generic_harness.rs"]
mod generic_harness;
#[path = "gh_links.rs"]
mod gh_links;
#[path = "gone_cwd.rs"]
mod gone_cwd;
#[path = "handover.rs"]
mod handover;
#[path = "heavy.rs"]
mod heavy;
#[path = "herd.rs"]
mod herd;
#[path = "history.rs"]
mod history;
#[path = "hook.rs"]
mod hook;
#[path = "hook_acp.rs"]
mod hook_acp;
#[path = "hook_own_folder.rs"]
mod hook_own_folder;
#[path = "hook_wrapped.rs"]
mod hook_wrapped;
#[path = "host_down.rs"]
mod host_down;
#[path = "host_history.rs"]
mod host_history;
#[path = "host_offline.rs"]
mod host_offline;
#[path = "host_sample.rs"]
mod host_sample;
#[path = "host_slots.rs"]
mod host_slots;
#[path = "host_sync.rs"]
mod host_sync;
#[path = "host_tab.rs"]
mod host_tab;
#[path = "host_tools.rs"]
mod host_tools;
#[path = "host_words.rs"]
mod host_words;
#[path = "hosts.rs"]
mod hosts;
#[path = "hosts_screen.rs"]
mod hosts_screen;
#[path = "hotspots.rs"]
mod hotspots;
#[path = "housekeep.rs"]
mod housekeep;
#[path = "hung_read.rs"]
mod hung_read;
#[path = "hung_root.rs"]
mod hung_root;
#[path = "hygiene.rs"]
mod hygiene;
#[path = "in_flight.rs"]
mod in_flight;
#[path = "in_flight_recovery.rs"]
mod in_flight_recovery;
#[path = "in_flight_total.rs"]
mod in_flight_total;
#[path = "issue_sheet_webkit.rs"]
mod issue_sheet_webkit;
#[path = "jobs.rs"]
mod jobs;
#[path = "keyboard_webkit.rs"]
mod keyboard_webkit;
#[path = "keychain_jam.rs"]
mod keychain_jam;
#[path = "kick.rs"]
mod kick;
#[path = "land.rs"]
mod land;
#[path = "lane_actions.rs"]
mod lane_actions;
#[path = "lane_asks.rs"]
mod lane_asks;
#[path = "lane_details.rs"]
mod lane_details;
#[path = "lane_fold.rs"]
mod lane_fold;
#[path = "lane_hog.rs"]
mod lane_hog;
#[path = "lane_host_move.rs"]
mod lane_host_move;
#[path = "lane_sandbox.rs"]
mod lane_sandbox;
#[path = "lanes_sheet.rs"]
mod lanes_sheet;
#[path = "lesson.rs"]
mod lesson;
#[path = "lifeboat.rs"]
mod lifeboat;
#[path = "limits.rs"]
mod limits;
#[path = "link.rs"]
mod link;
#[path = "local.rs"]
mod local;
#[path = "local_screens.rs"]
mod local_screens;
#[path = "log_share.rs"]
mod log_share;
#[path = "m3.rs"]
mod m3;
#[path = "m3_fixes.rs"]
mod m3_fixes;
#[path = "merge.rs"]
mod merge;
#[path = "migrate.rs"]
mod migrate;
#[path = "narrow_refspec.rs"]
mod narrow_refspec;
#[path = "needs_human.rs"]
mod needs_human;
#[path = "never_started.rs"]
mod never_started;
#[path = "nightly_workflows.rs"]
mod nightly_workflows;
#[path = "offline_tick.rs"]
mod offline_tick;
#[path = "orchestrator.rs"]
mod orchestrator;
#[path = "orchestrator_adopt.rs"]
mod orchestrator_adopt;
#[path = "orchestrator_cards.rs"]
mod orchestrator_cards;
#[path = "orchestrator_cold_start.rs"]
mod orchestrator_cold_start;
#[path = "orchestrator_default.rs"]
mod orchestrator_default;
#[path = "orchestrator_lanes.rs"]
mod orchestrator_lanes;
#[path = "orchestrator_names.rs"]
mod orchestrator_names;
#[path = "orchestrator_policy.rs"]
mod orchestrator_policy;
#[path = "orchestrator_reviews.rs"]
mod orchestrator_reviews;
#[path = "orphan_issue.rs"]
mod orphan_issue;
#[path = "orphans.rs"]
mod orphans;
#[path = "overlap.rs"]
mod overlap;
#[path = "overloaded.rs"]
mod overloaded;
#[path = "owner_extend.rs"]
mod owner_extend;
#[path = "page.rs"]
mod page;
#[path = "page_drafts.rs"]
mod page_drafts;
#[path = "pair_status.rs"]
mod pair_status;
#[path = "parity_check.rs"]
mod parity_check;
#[path = "parity_webkit.rs"]
mod parity_webkit;
#[path = "parked.rs"]
mod parked;
#[path = "pass_profile.rs"]
mod pass_profile;
#[path = "pause_kill.rs"]
mod pause_kill;
#[path = "pending_actions.rs"]
mod pending_actions;
#[path = "phone_timings.rs"]
mod phone_timings;
#[path = "pipeline.rs"]
mod pipeline;
#[path = "playbooks.rs"]
mod playbooks;
#[path = "pr_adopt.rs"]
mod pr_adopt;
#[path = "pr_snapshot.rs"]
mod pr_snapshot;
#[path = "promote.rs"]
mod promote;
#[path = "promote_hook.rs"]
mod promote_hook;
#[path = "proof.rs"]
mod proof;
#[path = "protection.rs"]
mod protection;
#[path = "queue_blockers.rs"]
mod queue_blockers;
#[path = "queue_board.rs"]
mod queue_board;
#[path = "queue_cross_repo.rs"]
mod queue_cross_repo;
#[path = "queue_graph.rs"]
mod queue_graph;
#[path = "queue_lanes.rs"]
mod queue_lanes;
#[path = "queue_paused.rs"]
mod queue_paused;
#[path = "queue_titles.rs"]
mod queue_titles;
#[path = "readme.rs"]
mod readme;
#[path = "reap.rs"]
mod reap;
#[path = "reclaim.rs"]
mod reclaim;
#[path = "release.rs"]
mod release;
#[path = "release_card.rs"]
mod release_card;
#[path = "release_halt.rs"]
mod release_halt;
#[path = "release_lock.rs"]
mod release_lock;
#[path = "release_promote.rs"]
mod release_promote;
#[path = "release_resume.rs"]
mod release_resume;
#[path = "remote_rules.rs"]
mod remote_rules;
#[path = "remote_sheet.rs"]
mod remote_sheet;
#[path = "remote_verdict.rs"]
mod remote_verdict;
#[path = "removed_host.rs"]
mod removed_host;
#[path = "report.rs"]
mod report;
#[path = "repro.rs"]
mod repro;
#[path = "repro_host.rs"]
mod repro_host;
#[path = "respawn_loop.rs"]
mod respawn_loop;
#[path = "respawn_pace.rs"]
mod respawn_pace;
#[path = "retention.rs"]
mod retention;
#[path = "retired_keys.rs"]
mod retired_keys;
#[path = "rev_no_verdict.rs"]
mod rev_no_verdict;
#[path = "rollout.rs"]
mod rollout;
#[path = "roots.rs"]
mod roots;
#[path = "round_images.rs"]
mod round_images;
#[path = "run_card.rs"]
mod run_card;
#[path = "runner_limits.rs"]
mod runner_limits;
#[path = "runtime_breaker.rs"]
mod runtime_breaker;
#[path = "sbin_path.rs"]
mod sbin_path;
#[path = "scene_device.rs"]
mod scene_device;
#[path = "schemes.rs"]
mod schemes;
#[path = "scratch.rs"]
mod scratch;
#[path = "screen_blocks.rs"]
mod screen_blocks;
#[path = "screen_fixtures.rs"]
mod screen_fixtures;
#[path = "screen_pages.rs"]
mod screen_pages;
#[path = "screens_parity.rs"]
mod screens_parity;
#[path = "search.rs"]
mod search;
#[path = "security.rs"]
mod security;
#[path = "self_update.rs"]
mod self_update;
#[path = "serial_groups.rs"]
mod serial_groups;
#[path = "serve_conn.rs"]
mod serve_conn;
#[path = "serve_exe.rs"]
mod serve_exe;
#[path = "serve_health.rs"]
mod serve_health;
#[path = "serve_live.rs"]
mod serve_live;
#[path = "serve_load.rs"]
mod serve_load;
#[path = "serve_web.rs"]
mod serve_web;
#[path = "serve_wire.rs"]
mod serve_wire;
#[path = "serve_workers.rs"]
mod serve_workers;
#[path = "serve_working_set.rs"]
mod serve_working_set;
#[path = "service.rs"]
mod service;
#[path = "set_notify.rs"]
mod set_notify;
#[path = "settled_snapshot.rs"]
mod settled_snapshot;
#[path = "setup_neutral.rs"]
mod setup_neutral;
#[path = "shed.rs"]
mod shed;
#[path = "shed_batch.rs"]
mod shed_batch;
#[path = "shed_floor.rs"]
mod shed_floor;
#[path = "shed_native.rs"]
mod shed_native;
#[path = "shed_others.rs"]
mod shed_others;
#[path = "shed_script.rs"]
mod shed_script;
#[path = "shed_version.rs"]
mod shed_version;
#[path = "signal.rs"]
mod signal;
#[path = "skill_check.rs"]
mod skill_check;
#[path = "skills_job.rs"]
mod skills_job;
#[path = "slo.rs"]
mod slo;
#[path = "spawn.rs"]
mod spawn;
#[path = "spawn_force.rs"]
mod spawn_force;
#[path = "spawn_guard.rs"]
mod spawn_guard;
#[path = "stale_rev.rs"]
mod stale_rev;
#[path = "stalled_lanes.rs"]
mod stalled_lanes;
#[path = "start_line.rs"]
mod start_line;
#[path = "state_db.rs"]
mod state_db;
#[path = "state_write.rs"]
mod state_write;
#[path = "store.rs"]
mod store;
#[path = "stream_quiet.rs"]
mod stream_quiet;
#[path = "tangelo.rs"]
mod tangelo;
#[path = "term_adapter.rs"]
mod term_adapter;
#[path = "themes.rs"]
mod themes;
#[path = "thread_handoff.rs"]
mod thread_handoff;
#[path = "thread_refs.rs"]
mod thread_refs;
#[path = "threads_tab.rs"]
mod threads_tab;
#[path = "tick_stuck.rs"]
mod tick_stuck;
#[path = "timer.rs"]
mod timer;
#[path = "timer_install.rs"]
mod timer_install;
#[path = "tmpdir.rs"]
mod tmpdir;
#[path = "top.rs"]
mod top;
#[path = "triage.rs"]
mod triage;
#[path = "turn.rs"]
mod turn;
#[path = "typed_choice.rs"]
mod typed_choice;
#[path = "ui_audit_hang.rs"]
mod ui_audit_hang;
#[path = "ui_lock.rs"]
mod ui_lock;
#[path = "ui_tokens.rs"]
mod ui_tokens;
#[path = "update_worktree.rs"]
mod update_worktree;
#[path = "url_links.rs"]
mod url_links;
#[path = "usage.rs"]
mod usage;
#[path = "verify_browser.rs"]
mod verify_browser;
#[path = "verify_stage.rs"]
mod verify_stage;
#[path = "view.rs"]
mod view;
#[path = "waiting.rs"]
mod waiting;
#[path = "webhook.rs"]
mod webhook;
#[path = "webpush.rs"]
mod webpush;
#[path = "wedged.rs"]
mod wedged;
#[path = "working_set.rs"]
mod working_set;
