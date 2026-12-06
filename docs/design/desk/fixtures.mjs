#!/usr/bin/env node
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

const out = new URL("./screens/", import.meta.url);
mkdirSync(out, { recursive: true });

const side = (current) => ({
  type: "sidebar",
  id: "side",
  label: "desk",
  brand: { label: "drover", href: "#needs", icon: "◈" },
  groups: [
    {
      links: [
        { label: "Needs you", href: "#needs", icon: "!", badge: { count: 3, tone: "bad" }, current: current === "needs" },
        { label: "In flight", href: "#inflight", icon: "▶", badge: { count: 9 }, current: current === "inflight" },
        { label: "Queued", href: "#queued", icon: "≡", badge: { count: 6 }, current: current === "queued" },
        { label: "Done", href: "#done", icon: "✓", current: current === "done" },
      ],
    },
    {
      title: "Work",
      links: [
        { label: "Backlog", href: "#queue", icon: "↕", current: current === "queue" },
        { label: "Projects", href: "#projects", icon: "◆", current: current === "projects" },
        { label: "Activity", href: "#events", icon: "≋", current: current === "events" },
        { label: "Lanes", href: "#lanes", icon: "⫶", badge: { count: 7 }, current: current === "lanes" },
        { label: "Gates", href: "#gates", icon: "▣", badge: { count: 1, tone: "bad" }, current: current === "gates" },
      ],
    },
    {
      title: "Channels",
      links: [
        {
          label: "acme-api",
          icon: "#",
          open: true,
          badge: { count: 1, tone: "warn" },
          children: [
            { label: "Rate limits for /v1/search", href: "#threads/t4", current: current === "t4" },
            { label: "OpenAPI spec", href: "#threads/t2" },
          ],
        },
        { label: "acme-web", href: "#threads/t5", icon: "#", badge: { count: 1, tone: "warn" } },
        { label: "all", href: "#threads/t1", icon: "#" },
      ],
    },
  ],
  footer: [
    { label: "Fleets", href: "#fleets", icon: "⚑" },
    { label: "Hosts", href: "#hosts", icon: "▤" },
    { label: "Open /play", href: "/play", icon: "↗" },
  ],
});

const cmdk = { label: "⌘K", icon: "search", tap: { sheet: "/screens/desk/commands" } };

const standin = (id, what) => ({ type: "text", id, markdown: `**⚠ STAND-IN** · ${what}` });

const rail = standin("k5", "K5 (blocks#640): on wide the sidebar opens labelled; at the pin it is this icon rail, labels on hover.");

const detailOf = (id) => ({
  type: "text",
  id: "split",
  markdown: `**⚠ STAND-IN** · K1: on wide this detail sits right of the ${id}, which stays in view; a phone pushes it, as here.`,
});

const backlog = {
  type: "screen",
  id: "queue",
  title: "Backlog",
  actions: [cmdk, { label: "Drive now", action: "drive", values: { fleet: "acme-web" } }],
  blocks: [
    side("queue"),
    rail,
    {
      type: "chips",
      id: "fleet",
      name: "fleet",
      action: "filter",
      options: [
        { label: "acme-web 6", value: "acme-web" },
        { label: "acme-api 3", value: "acme-api" },
        { label: "docs 2", value: "docs" },
      ],
      selected: ["acme-web"],
    },
    {
      type: "section",
      id: "ranked",
      header: "queued (6) · drag to rank",
      footer: "A drop sends the new order; drover runs one queue mv or refuses STALE.",
      blocks: [
        {
          type: "list",
          id: "rank",
          reorder: { action: "queue-mv", name: "rank" },
          empty: "Nothing queued. Add an issue with drover queue add.",
          rows: [
            { type: "row", id: "q52", handle: true, title: "#52 Dark mode tokens", subtitle: "design first", badge: { text: "design", tone: "needs" }, tap: { sheet: "/screens/issues/acme-web/52" } },
            { type: "row", id: "q49", handle: true, title: "#49 Checkout address form", subtitle: "epic #40", tap: { sheet: "/screens/issues/acme-web/49" } },
            { type: "row", id: "q53", handle: true, title: "#53 Saved carts", subtitle: { text: "blocked by #49", tone: "warn" }, badge: { text: "blocked", tone: "warn" }, tap: { sheet: "/screens/issues/acme-web/53" } },
            { type: "row", id: "q47", handle: true, title: "#47 Image CDN headers", subtitle: "serial · docker", tap: { sheet: "/screens/issues/acme-web/47" } },
            { type: "row", id: "q55", handle: true, title: "#55 Flaky login test", subtitle: "repro first", badge: { text: "repro", tone: "info" }, tap: { sheet: "/screens/issues/acme-web/55" } },
          ],
        },
        {
          type: "list",
          id: "unqueued",
          rows: [{ type: "row", id: "open", title: "Not queued", subtitle: "14 open issues", accessory: "chevron", value: "14", tap: { sheet: "/screens/desk/issues?view=open&fleet=acme-web" } }],
        },
      ],
    },
    {
      type: "section",
      id: "projects",
      header: "projects (3) · merged / total",
      blocks: [
        standin("k3", "K3: each bar sits under its epic's row; here a steps block draws them."),
        {
          type: "steps",
          id: "epics",
          bars: [
            { label: "#40 Checkout v2", sub: "5 of 8 merged", value: 62, tone: "working" },
            { label: "#31 Mobile release", sub: "9 of 10 merged", value: 90, tone: "ok" },
            { label: "#58 Search", sub: "0 of 4 merged", value: 0, tone: "idle" },
          ],
        },
      ],
    },
  ],
};

const issue = {
  type: "screen",
  id: "issue",
  title: "#49 Checkout address form",
  back: "#queue",
  actions: [cmdk, { label: "Open thread", tap: { thread: "t4" } }],
  blocks: [
    side("queue"),
    rail,
    detailOf("Backlog"),
    {
      type: "stat",
      id: "facts",
      items: [
        { label: "state", value: "queued", tone: "idle" },
        { label: "queue place", value: "2 of 5" },
        { label: "project", value: "#40 · 5 of 8" },
        { label: "rounds", value: "0" },
      ],
    },
    {
      type: "steps",
      id: "flow",
      current: "queued",
      steps: [
        { id: "queued", label: "queued" },
        { id: "impl", label: "impl" },
        { id: "review", label: "review" },
        { id: "ready", label: "ready" },
        { id: "merged", label: "merged" },
      ],
    },
    {
      type: "section",
      id: "spec",
      header: "spec (current)",
      blocks: [
        {
          type: "text",
          id: "body",
          markdown: "One address form for checkout and the account page: postcode lookup, saved addresses first, errors under each field.\n\n**AC.** The form passes the 390 px gate; a saved address fills every field.",
        },
      ],
    },
    {
      type: "list",
      id: "parts",
      rows: [
        { type: "row", id: "amend", title: "Amendments", subtitle: "1 · 3 Dec, by owner", accessory: "chevron", tap: { sheet: "/screens/issues/acme-web/49?part=amendments" } },
        { type: "row", id: "asks", title: "Asks", subtitle: "none open", value: "0", accessory: "chevron", tap: { sheet: "/screens/issues/acme-web/49?part=asks" } },
        { type: "row", id: "blocks", title: "Blocks", subtitle: "#53 Saved carts waits on it", accessory: "chevron", tap: { sheet: "/screens/issues/acme-web/53" } },
      ],
    },
  ],
};

const step = (id, title, sub, kind, tone, when, tap) => ({ type: "row", id, title, subtitle: sub, badge: { text: kind, tone }, value: when, tap });

const activity = {
  type: "screen",
  id: "events",
  title: "Activity",
  actions: [cmdk],
  blocks: [
    side("events"),
    rail,
    {
      type: "chips",
      id: "steps",
      name: "step",
      action: "filter",
      multi: true,
      options: ["all", "push", "turn", "ci", "round", "verdict", "ask", "message", "merge"].map((v) => ({ label: v, value: v })),
      selected: ["all"],
    },
    {
      type: "section",
      id: "today",
      header: "today · every fleet",
      blocks: [
        {
          type: "list",
          id: "feed",
          empty: "No lane steps yet today.",
          more: "/screens/desk/activity?before=4120",
          rows: [
            step("e1", "acme-web#44 review 2 FAIL", "1 blocking finding", "verdict", "bad", "now", { sheet: "/screens/prs/acme-web/61" }),
            step("e2", "acme-web#44 gates green", "10 gates · 6m 12s", "ci", "ok", "2m", { sheet: "/screens/gates/acme-web/run/902" }),
            step("e3", "acme-api#21 asks you", "429 or queue?", "ask", "needs", "4m", { sheet: "/screens/asks/acme-api/33" }),
            step("e4", "acme-web#44 pushed 3f2a9c1", "fix 1 · impl", "push", "info", "9m", { sheet: "/screens/prs/acme-web/61" }),
            step("e5", "acme-web#44 turn done", "fix 1 · impl", "turn", "working", "9m", { sheet: "/screens/issues/acme-web/44" }),
            step("e6", "Rate limits for /v1/search: you answered", "600 a minute, burst 100", "message", "accent", "21m", { thread: "t4" }),
            step("e7", "acme-api#17 fix round 1", "rev FAIL · boat1", "round", "warn", "34m", { sheet: "/screens/issues/acme-api/17" }),
            step("e8", "docs#8 merged", "PR #12 · 2 rounds", "merge", "done", "52m", { sheet: "/screens/prs/docs/12" }),
          ],
        },
      ],
    },
  ],
};

const pr = {
  type: "screen",
  id: "pr",
  title: "PR #61 Mobile e2e suite",
  back: "#events",
  actions: [cmdk],
  blocks: [
    side("events"),
    rail,
    detailOf("feed"),
    {
      type: "stat",
      id: "head",
      items: [
        { label: "head", value: "3f2a9c1" },
        { label: "gates", value: "green", tone: "ok" },
        { label: "review 2", value: "FAIL", tone: "bad" },
        { label: "diff", value: "+212 −38" },
      ],
    },
    {
      type: "list",
      id: "checks",
      rows: [
        { type: "row", id: "gates", title: "gates", subtitle: "10 of 10 · 6m 12s", badge: { text: "pass", tone: "ok" }, accessory: "chevron", tap: { sheet: "/screens/gates/acme-web/run/902" } },
        { type: "row", id: "review", title: "review 2", subtitle: { text: "blocking [ac] login.spec.ts:41", tone: "bad" }, badge: { text: "fail", tone: "bad" }, accessory: "chevron", tap: { sheet: "/screens/verdicts/acme-web/44/4" } },
      ],
    },
    {
      type: "section",
      id: "files",
      header: "diff · 4 files",
      blocks: [
        standin("pr544", "blocks#544: a file list and a fold per file; here one diff block per file."),
        {
          type: "diff",
          id: "d1",
          file: "tests/e2e/login.spec.ts",
          summary: "+18 −6",
          hunks: [
            {
              at: "@@ -38,9 +38,21 @@",
              lines: [
                " test.describe('login', () => {",
                "-  test('signs in', async ({ page }) => {",
                "+  for (const browser of ['webkit', 'chromium']) {",
                "+    test(`signs in on ${browser}`, async ({ page }) => {",
                "     await page.goto('/login');",
                "-    await page.fill('#email', USER);",
                "+      await page.getByLabel('Email').fill(USER);",
              ],
            },
          ],
        },
      ],
    },
  ],
};

const laneRow = (id, title, sub, tone, when) => ({ type: "row", id, title, subtitle: sub, value: when, figure: { state: tone }, accessory: "chevron", tap: { sheet: `/screens/lanes/${id}` } });

const lanes = {
  type: "screen",
  id: "lanes",
  title: "Lanes",
  actions: [cmdk],
  blocks: [
    side("lanes"),
    rail,
    {
      type: "section",
      id: "working",
      header: "working (2)",
      blocks: [
        {
          type: "list",
          id: "w",
          rows: [
            laneRow("acme-web-impl-44", "acme-web#44 impl", "fix 2 · boat1 · editing", "working", "12m"),
            laneRow("acme-api-rev-15", "acme-api#15 rev", "review 1 · mini · reading the diff", "working", "4m"),
          ],
        },
      ],
    },
    {
      type: "section",
      id: "gates",
      header: "gates (1)",
      blocks: [{ type: "list", id: "g", rows: [laneRow("acme-web-impl-41", "acme-web#41 impl", "check at 9be01d2 · 3m", "info", "3m")] }],
    },
    {
      type: "section",
      id: "owner",
      header: "owner (1)",
      blocks: [{ type: "list", id: "o", rows: [laneRow("acme-api-impl-21", "acme-api#21 impl", "asks: 429 or queue?", "needs", "4m")] }],
    },
    {
      type: "section",
      id: "held",
      header: "held (1)",
      blocks: [{ type: "list", id: "h", rows: [laneRow("acme-web-impl-48", "acme-web#48 impl", "serial group busy (#47)", "idle", "1h")] }],
    },
    {
      type: "section",
      id: "stuck",
      header: "stuck (1)",
      blocks: [{ type: "list", id: "s", rows: [laneRow("acme-api-impl-19", "acme-api#19 impl", "lane gone · nothing drives this", "fail", "2d")] }],
    },
  ],
};

const lane = {
  type: "screen",
  id: "lane",
  title: "acme-web-impl-44",
  back: "#lanes",
  actions: [cmdk, { label: "Stop", action: "stop", tone: "bad", values: { agent: "acme-web-impl-44" }, confirm: { title: "Stop acme-web-impl-44?", message: "The lane pauses; its work stays in the worktree.", ok: "Stop" } }],
  blocks: [
    side("lanes"),
    rail,
    {
      type: "message",
      id: "m1",
      name: "drover",
      role: "system",
      time: "14:02",
      blocks: [{ type: "text", id: "m1t", markdown: "Fix round 2: review 2 FAIL, 1 blocking finding at `login.spec.ts:41`." }],
    },
    {
      type: "message",
      id: "m2",
      name: "impl",
      role: "agent",
      time: "14:03",
      blocks: [
        { type: "text", id: "m2t", markdown: "WebKit still finds `#password`. I'll use the label and rerun one spec." },
        { type: "tool", id: "t1", name: "Read", state: "done", summary: "login.spec.ts · 64 lines" },
        { type: "tool", id: "t2", name: "Edit", state: "done", summary: "login.spec.ts · +2 −1" },
        standin("k4", "K4: this diff is drawn inside the Edit call above."),
        {
          type: "diff",
          id: "t2d",
          file: "tests/e2e/login.spec.ts",
          summary: "+2 −1",
          hunks: [
            {
              at: "@@ -44,4 +44,5 @@",
              lines: ["     await page.goto('/login');", "-    await page.fill('#password', PASS);", "+    await page.getByLabel('Password').fill(PASS);", "+    await expect(page).toHaveURL('/home');"],
            },
          ],
        },
      ],
    },
    {
      type: "card",
      id: "perm",
      kind: "ask",
      title: "Run pnpm playwright test login?",
      subtitle: "impl asks for permission",
      tone: "needs",
      blocks: [
        {
          type: "choice",
          id: "perm-pick",
          action: "permit",
          values: { agent: "acme-web-impl-44", prompt: "p7" },
          options: [
            { label: "Allow once", value: "once" },
            { label: "Deny", value: "deny" },
          ],
          recommended: "once",
        },
      ],
    },
    { type: "tool", id: "t3", name: "Bash", state: "running", summary: "waits for your answer above" },
  ],
};

const commands = {
  type: "modal",
  id: "commands",
  title: "⌘K",
  variant: "dialog",
  blocks: [
    standin("k2", "K2: opens over any view on ⌘K; typing reads this screen again with ?q=."),
    {
      type: "form",
      id: "q",
      action: "search",
      fields: [{ type: "text", name: "q", label: "Search", placeholder: "A view, an action or an issue", value: "chec" }],
    },
    {
      type: "list",
      id: "found",
      empty: "Nothing matches.",
      rows: [
        { type: "row", id: "c1", title: "#49 Checkout address form", subtitle: "acme-web · queued 2 of 5", badge: { text: "issue", tone: "info" }, tap: { sheet: "/screens/issues/acme-web/49" } },
        { type: "row", id: "c2", title: "#40 Checkout v2", subtitle: "project · 5 of 8", badge: { text: "project", tone: "accent" }, tap: { sheet: "/screens/issues/acme-web/40" } },
        { type: "row", id: "c3", title: "Pipeline: land mode and premerge checks", subtitle: "all · channel", badge: { text: "thread", tone: "mute" }, tap: { thread: "t3" } },
        { type: "row", id: "c4", title: "Run check on acme-web", subtitle: "action", badge: { text: "action", tone: "warn" }, tap: { action: "rerun", values: { fleet: "acme-web" } } },
      ],
    },
  ],
};

const t4 = JSON.parse(readFileSync(new URL("../../../fixtures/screens/threads-t4.demo.json", import.meta.url), "utf8"));
const runCard = {
  type: "card",
  id: "run-r7",
  kind: "run",
  title: "Load-test /v1/search on staging before #52 merges",
  blocks: [{ type: "run", id: "r7", action: "run-card", command: "k6 run load/search.js", sha: "8c41d0e2a9f3", dir: "acme-api", touches: "staging API only, about 6 000 requests", until: "2026-10-31T07:05:00Z" }],
};
const [say] = t4.blocks.filter((b) => b.type === "composer");
const thread = {
  type: "screen",
  id: "thread",
  title: t4.title,
  actions: [cmdk, ...t4.actions],
  blocks: [
    side("t4"),
    rail,
    ...t4.blocks.filter((b) => b.type === "row"),
    { type: "section", id: "said", header: "earlier messages scroll up", blocks: [...t4.blocks.filter((b) => ["m-97", "m-101", "m-102", "m-103"].includes(b.id)), runCard] },
    say,
  ],
};

const run = (id, title, sub, state, tone, when) => ({ type: "row", id, title, subtitle: sub, badge: { text: state, tone }, value: when, accessory: "chevron", tap: { sheet: `/screens/gates/acme-web/run/${id.slice(1)}` } });

const gates = {
  type: "screen",
  id: "gates",
  title: "Gates",
  actions: [cmdk],
  blocks: [
    side("gates"),
    rail,
    {
      type: "chips",
      id: "fleet",
      name: "fleet",
      action: "filter",
      options: [
        { label: "acme-web", value: "acme-web" },
        { label: "acme-api", value: "acme-api" },
        { label: "docs", value: "docs" },
      ],
      selected: ["acme-web"],
    },
    {
      type: "stat",
      id: "now",
      items: [
        { label: "integration", value: "red", tone: "bad" },
        { label: "PR heads", value: "2 of 3 green" },
        { label: "flaky", value: "1", tone: "warn" },
        { label: "nightly", value: "green", tone: "ok" },
      ],
    },
    {
      type: "section",
      id: "head",
      header: "integration head · 9be01d2",
      blocks: [
        {
          type: "list",
          id: "head-runs",
          rows: [
            run("r904", "check", { text: "ui-390 failed at step 7 of 10", tone: "bad" }, "failed", "bad", "18m"),
            run("r899", "deploy-staging", "waits on your run card", "waiting", "needs", "20m"),
          ],
        },
      ],
    },
    {
      type: "section",
      id: "prs",
      header: "PR heads",
      blocks: [
        {
          type: "list",
          id: "pr-runs",
          rows: [
            run("r902", "#44 PR #61 · 3f2a9c1", "check · 10 of 10", "success", "ok", "2m"),
            run("r905", "#41 PR #59 · 9be01d2", "check · step 4 of 10", "running", "working", "3m"),
            run("r897", "#38 PR #57 · 12ac0fe", "check · 10 of 10", "success", "ok", "1h"),
          ],
        },
      ],
    },
    {
      type: "section",
      id: "watch",
      header: "flaky and nightly",
      blocks: [
        {
          type: "list",
          id: "watch-rows",
          rows: [
            { type: "row", id: "fl1", title: "flaky: login signs in on webkit", subtitle: "3 of last 20 · #57", badge: { text: "flaky", tone: "warn" }, accessory: "chevron", tap: { sheet: "/screens/issues/acme-web/57" } },
            { type: "row", id: "nt1", title: "nightly soak", subtitle: "every gate green at 02:00", badge: { text: "green", tone: "ok" } },
          ],
        },
      ],
    },
  ],
};

const gateStep = (id, name, state, tone, secs) => ({ type: "row", id, title: name, badge: { text: state, tone }, value: secs });

const gateRun = {
  type: "screen",
  id: "run",
  title: "check · run 904",
  back: "#gates",
  actions: [cmdk, { label: "Rerun", action: "pipeline-rerun", values: { fleet: "acme-web", run: 904 } }],
  blocks: [
    side("gates"),
    rail,
    detailOf("Gates list"),
    {
      type: "stat",
      id: "facts",
      items: [
        { label: "sha", value: "9be01d2" },
        { label: "trigger", value: "integration push" },
        { label: "state", value: "failed", tone: "bad" },
        { label: "took", value: "4m 51s" },
      ],
    },
    {
      type: "list",
      id: "steps",
      rows: [
        gateStep("s5", "rust/clippy", "pass", "ok", "1m 40s"),
        gateStep("s6", "local/test-core", "pass", "ok", "2m 02s"),
        { ...gateStep("s7", "local/ui-390", "fail", "bad", "38s"), subtitle: { text: "exit 1 · settings sheet overflows at 390", tone: "bad" } },
        gateStep("s8", "local/webkit-sheet", "skipped", "mute", "–"),
      ],
    },
    {
      type: "section",
      id: "tail",
      header: "local/ui-390 · log tail",
      blocks: [{ type: "text", id: "log", markdown: "```\nui-390: settings.spec: sheet width 412 > 390\n  at screens/settings.json · block 'panes'\n1 failed, 23 passed (38s)\n```" }],
    },
    {
      type: "list",
      id: "kept",
      rows: [
        { type: "row", id: "k1", title: "ui-390/settings.png", subtitle: "kept file", accessory: "chevron", tap: { sheet: "/screens/gates/acme-web/run/904/kept/7/settings.png" } },
        { type: "row", id: "k2", title: "ui-390/report.json", subtitle: "kept file", accessory: "chevron", tap: { sheet: "/screens/gates/acme-web/run/904/kept/7/report.json" } },
      ],
    },
  ],
};

const issueRow = (fleet, n, title, state, tone, waiting, when, more = {}) => ({ type: "row", id: `${fleet}-${n}`, title: `${fleet}#${n} ${title}`, subtitle: waiting, badge: { text: state, tone }, value: when, accessory: "chevron", tap: { sheet: `/screens/issues/${fleet}/${n}` }, ...more });

const view = (id, title, header, empty, rows, more) => ({
  type: "screen",
  id,
  title,
  actions: [cmdk],
  blocks: [
    side(id),
    rail,
    {
      type: "chips",
      id: "fleets",
      name: "fleet",
      action: "filter",
      multi: true,
      options: ["all", "acme-web", "acme-api", "docs"].map((v) => ({ label: v, value: v })),
      selected: ["all"],
    },
    { type: "section", id: "rows", header, blocks: [{ type: "list", id: "issues", empty, more, rows }] },
  ],
});

const inflight = view("inflight", "In flight", "in flight (9) · every fleet", "Nothing in flight.", [
  issueRow("acme-web", 44, "Mobile e2e suite", "fix 2", "working", "impl editing · review 2 FAIL at login.spec.ts:41", "12m"),
  issueRow("acme-api", 21, "Per-key auth", "impl", "needs", { text: "asks you: 429 or queue?", tone: "warn" }, "4m"),
  issueRow("acme-api", 15, "Webhook retries", "review 1", "working", "rev reading the diff · PR #31", "4m"),
  issueRow("acme-web", 41, "Settings sheet", "fix 1", "info", "gates running at 9be01d2 · PR #59", "3m"),
  issueRow("acme-web", 38, "Contrast audit", "ready", "ok", "green · merges on the next drive pass", "1h"),
  issueRow("acme-web", 48, "Settings panes", "held", "idle", "serial group busy (#47) · PR #60 open", "1h"),
  issueRow("acme-api", 19, "Search index", "fix 1", "fail", { text: "stuck: lane gone, nothing drives this", tone: "bad" }, "2d"),
], "/screens/desk/issues?view=flight&before=19");

const queued = view("queued", "Queued", "queued (6) · in run order", "Nothing queued.", [
  issueRow("acme-web", 52, "Dark mode tokens", "queued", "idle", "next · design first", "1d"),
  issueRow("acme-web", 49, "Checkout address form", "queued", "idle", "2 of 5 · epic #40", "2d"),
  issueRow("acme-api", 52, "Rate-limit /v1/search per key", "queued", "idle", "after #21 · filed from Rate limits for /v1/search", "38m"),
  issueRow("acme-web", 53, "Saved carts", "blocked", "warn", { text: "blocked by #49", tone: "warn" }, "2d"),
  issueRow("acme-web", 47, "Image CDN headers", "queued", "idle", "serial · needs docker", "3d"),
  issueRow("docs", 9, "Migration guide", "queued", "idle", "1 of 2", "5d"),
]);

const done = view("done", "Done", "done · last 7 days, newest first", "Nothing merged or closed in 7 days.", [
  issueRow("docs", 8, "Quickstart rewrite", "merged", "done", "PR #12 · 2 rounds", "52m"),
  issueRow("acme-web", 36, "Login rate banner", "merged", "done", "PR #55 · 1 round", "5h"),
  issueRow("acme-api", 14, "Request ids in logs", "merged", "done", "PR #29 · 3 rounds", "1d"),
  issueRow("acme-web", 35, "Old cart page", "closed", "mute", "superseded by #49", "2d"),
  issueRow("acme-api", 12, "Healthz path", "closed", "mute", "duplicate of #11", "4d"),
]);

for (const [name, s] of Object.entries({ "1-backlog": backlog, "1-issue": issue, "2-activity": activity, "2-pr": pr, "3-lanes": lanes, "3-lane": lane, "4-commands": commands, "5-thread": thread, "6-gates": gates, "6-run": gateRun, "7-inflight": inflight, "7-queued": queued, "7-done": done })) {
  writeFileSync(new URL(`${name}.json`, out), JSON.stringify(s, null, 2) + "\n");
}
