use super::model::{
    blocker_tap, closed_refs, issue_labels, issue_tap, issue_title, item_blockers, matches, stage_of, stage_tone,
    BlockerRef, DeskItem, Filter, LabelChip,
};
use crate::config::{Config, TrackerKind};
use crate::epic::{Epic, Member};
use crate::events::Log;
use crate::serve::kit::{label, plain, titled, toned, Kind};
use crate::serve::screens::parts::rows_list;
use crate::serve::Ctx;
use blocks_core as k;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize)]
pub(in crate::serve) struct GraphNode {
    pub(in crate::serve) id: String,
    pub(in crate::serve) fleet: Option<String>,
    pub(in crate::serve) issue: u64,
    pub(in crate::serve) label: String,
    pub(in crate::serve) stage: String,
    pub(in crate::serve) tone: String,
    pub(in crate::serve) ghost: bool,
    pub(in crate::serve) dim: bool,
    pub(in crate::serve) labels: Vec<LabelChip>,
    #[serde(skip)]
    pub(in crate::serve) tap: k::Tap,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::serve) struct GraphEdge {
    pub(in crate::serve) from: String,
    pub(in crate::serve) to: String,
    pub(in crate::serve) cycle: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::serve) struct GraphCycle {
    pub(in crate::serve) nodes: Vec<String>,
    pub(in crate::serve) label: String,
    #[serde(skip)]
    pub(in crate::serve) tap: Option<k::Tap>,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::serve) struct DepGraph {
    pub(in crate::serve) title: String,
    pub(in crate::serve) selected: Option<String>,
    pub(in crate::serve) nodes: Vec<GraphNode>,
    pub(in crate::serve) edges: Vec<GraphEdge>,
    pub(in crate::serve) cycles: Vec<GraphCycle>,
}

fn node_id(fleet: &str, issue: u64) -> String {
    format!("{fleet}#{issue}")
}

fn ext_id(b: &BlockerRef) -> String {
    match &b.fleet {
        Some(f) => node_id(f, b.issue),
        None => b.text.clone(),
    }
}

fn tone_name(t: &k::Tone) -> &'static str {
    match t {
        k::Tone::Ok => "ok",
        k::Tone::Warn => "warn",
        k::Tone::Bad => "bad",
        k::Tone::Info => "info",
        k::Tone::Working => "working",
        k::Tone::Needs => "needs",
        k::Tone::Idle => "idle",
        k::Tone::Done => "done",
        _ => "mute",
    }
}

fn parse_tone(s: &str) -> k::Tone {
    match s {
        "ok" => k::Tone::Ok,
        "warn" => k::Tone::Warn,
        "bad" => k::Tone::Bad,
        "info" => k::Tone::Info,
        "working" => k::Tone::Working,
        "needs" => k::Tone::Needs,
        "idle" => k::Tone::Idle,
        "done" => k::Tone::Done,
        _ => k::Tone::Mute,
    }
}

fn short_label(prefix: &str, title: &str) -> String {
    let clean = title.trim();
    if clean.is_empty() {
        return prefix.to_string();
    }
    let cut: String = clean.chars().take(36).collect();
    if cut.len() < clean.len() {
        format!("{prefix} {cut}…")
    } else {
        format!("{prefix} {clean}")
    }
}

fn local_closed_set(ctx: &Ctx, cfg: &Config) -> BTreeSet<(String, u64)> {
    let mut set = BTreeSet::new();
    for (fname, fc) in &cfg.fleet {
        if fc.tracker == TrackerKind::Local {
            let t = crate::tracker::local::LocalTracker::new(ctx, fname, fc.issue_start.unwrap_or(1));
            for i in t.all("closed").unwrap_or_default() {
                set.insert((fname.clone(), i.number));
            }
        }
    }
    set
}

fn node_from_known(
    ctx: &Ctx,
    cfg: &Config,
    ev: &Log,
    fleet: &str,
    issue: u64,
    show_fleet: bool,
    ghost: bool,
    dim: bool,
) -> GraphNode {
    let raw = ev
        .states
        .get(&(fleet.to_string(), issue))
        .map_or("queued", |s| s.state.as_str());
    let (stage, badge) = stage_of(ev, fleet, issue, raw);
    let t = stage_tone(stage, badge);
    let prefix = if show_fleet {
        format!("{fleet}#{issue}")
    } else {
        format!("#{issue}")
    };
    let title = issue_title(ctx, cfg, fleet, issue);
    let labels = issue_labels(ctx, cfg, fleet, issue);
    GraphNode {
        id: node_id(fleet, issue),
        fleet: Some(fleet.to_string()),
        issue,
        label: short_label(&prefix, &title),
        stage: stage.to_string(),
        tone: tone_name(&t).to_string(),
        ghost,
        dim,
        labels,
        tap: issue_tap(cfg, fleet, issue),
    }
}

fn node_from_item(cfg: &Config, item: &DeskItem, show_fleet: bool) -> GraphNode {
    let t = stage_tone(&item.stage, item.badge.as_deref());
    let prefix = if show_fleet {
        format!("{}#{}", item.fleet, item.issue)
    } else {
        format!("#{}", item.issue)
    };
    GraphNode {
        id: node_id(&item.fleet, item.issue),
        fleet: Some(item.fleet.clone()),
        issue: item.issue,
        label: short_label(&prefix, &item.title),
        stage: item.stage.clone(),
        tone: tone_name(&t).to_string(),
        ghost: false,
        dim: false,
        labels: item.labels.clone(),
        tap: issue_tap(cfg, &item.fleet, item.issue),
    }
}

fn node_from_blocker(
    ctx: &Ctx,
    cfg: &Config,
    ev: &Log,
    b: &BlockerRef,
    base_fleet: Option<&str>,
    ghost: bool,
    dim: bool,
) -> GraphNode {
    if let Some(bf) = &b.fleet {
        let show_fleet = base_fleet.is_none_or(|f| f != bf);
        return node_from_known(ctx, cfg, ev, bf, b.issue, show_fleet, ghost, dim);
    }
    GraphNode {
        id: ext_id(b),
        fleet: None,
        issue: b.issue,
        label: b.text.clone(),
        stage: if b.open { "queued" } else { "merged" }.into(),
        tone: if b.open { "idle" } else { "done" }.into(),
        ghost,
        dim,
        labels: vec![],
        tap: blocker_tap(cfg, b),
    }
}

struct Tarjan<'a> {
    adj: &'a BTreeMap<String, Vec<String>>,
    idx: usize,
    index: BTreeMap<String, usize>,
    low: BTreeMap<String, usize>,
    on_stack: BTreeSet<String>,
    stack: Vec<String>,
    sccs: Vec<Vec<String>>,
}

impl Tarjan<'_> {
    fn visit(&mut self, v: &str) {
        let cur = self.idx;
        self.idx += 1;
        self.index.insert(v.to_string(), cur);
        self.low.insert(v.to_string(), cur);
        self.stack.push(v.to_string());
        self.on_stack.insert(v.to_string());
        if let Some(nexts) = self.adj.get(v) {
            for w in nexts {
                if !self.index.contains_key(w) {
                    self.visit(w);
                    let lw = self.low.get(w).copied().unwrap_or(cur);
                    let lv = self.low.get(v).copied().unwrap_or(cur);
                    self.low.insert(v.to_string(), lv.min(lw));
                } else if self.on_stack.contains(w) {
                    let iw = self.index.get(w).copied().unwrap_or(cur);
                    let lv = self.low.get(v).copied().unwrap_or(cur);
                    self.low.insert(v.to_string(), lv.min(iw));
                }
            }
        }
        if self.low.get(v) == self.index.get(v) {
            let mut comp = vec![];
            while let Some(w) = self.stack.pop() {
                self.on_stack.remove(&w);
                let done = w == v;
                comp.push(w);
                if done {
                    break;
                }
            }
            comp.reverse();
            self.sccs.push(comp);
        }
    }
}

fn mark_cycles(nodes: &[GraphNode], edges: &mut [GraphEdge]) -> Vec<GraphCycle> {
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for n in nodes {
        adj.entry(n.id.clone()).or_default();
    }
    for e in edges.iter() {
        adj.entry(e.from.clone()).or_default().push(e.to.clone());
    }
    let mut t = Tarjan {
        adj: &adj,
        idx: 0,
        index: BTreeMap::new(),
        low: BTreeMap::new(),
        on_stack: BTreeSet::new(),
        stack: vec![],
        sccs: vec![],
    };
    let keys: Vec<String> = adj.keys().cloned().collect();
    for k in &keys {
        if !t.index.contains_key(k) {
            t.visit(k);
        }
    }
    let mut cyclic_sets: Vec<BTreeSet<String>> = vec![];
    let mut cycles = vec![];
    for comp in t.sccs {
        let self_loop = comp.len() == 1
            && comp
                .first()
                .is_some_and(|v| edges.iter().any(|e| &e.from == v && &e.to == v));
        if comp.len() < 2 && !self_loop {
            continue;
        }
        let set: BTreeSet<String> = comp.iter().cloned().collect();
        let names: Vec<String> = comp
            .iter()
            .map(|id| {
                nodes
                    .iter()
                    .find(|n| &n.id == id)
                    .map_or_else(|| id.clone(), |n| format!("#{}", n.issue))
            })
            .collect();
        let tap = comp
            .first()
            .and_then(|id| nodes.iter().find(|n| &n.id == id))
            .map(|n| n.tap.clone());
        cycles.push(GraphCycle {
            nodes: comp,
            label: format!("Cycle: {}", names.join(" ⇄ ")),
            tap,
        });
        cyclic_sets.push(set);
    }
    for e in edges.iter_mut() {
        e.cycle = cyclic_sets.iter().any(|s| s.contains(&e.from) && s.contains(&e.to));
    }
    cycles
}

pub(in crate::serve) fn queue_graph(
    ctx: &Ctx,
    cfg: &Config,
    ev: &Log,
    items: &[DeskItem],
    filter: &Filter,
) -> DepGraph {
    let filtered: Vec<&DeskItem> = items.iter().filter(|i| matches(i, filter)).collect();
    let in_filter: BTreeMap<String, &DeskItem> = filtered.iter().map(|i| (node_id(&i.fleet, i.issue), *i)).collect();
    let single_fleet = (filter.fleets.len() == 1)
        .then(|| filter.fleets.first().map(String::as_str))
        .flatten()
        .or_else(|| {
            (cfg.fleet.len() == 1)
                .then(|| cfg.fleet.keys().next().map(String::as_str))
                .flatten()
        });
    let show_fleet = single_fleet.is_none();

    let mut nodes: BTreeMap<String, GraphNode> = BTreeMap::new();
    let mut edges: Vec<GraphEdge> = vec![];
    let mut edge_seen: BTreeSet<(String, String)> = BTreeSet::new();

    for it in &filtered {
        let to_id = node_id(&it.fleet, it.issue);
        for b in &it.blockers {
            let from_id = ext_id(b);
            if edge_seen.insert((from_id.clone(), to_id.clone())) {
                edges.push(GraphEdge {
                    from: from_id.clone(),
                    to: to_id.clone(),
                    cycle: false,
                });
            }
            nodes
                .entry(to_id.clone())
                .or_insert_with(|| node_from_item(cfg, it, show_fleet));
            nodes.entry(from_id.clone()).or_insert_with(|| {
                if let Some(found) = in_filter.get(&from_id) {
                    node_from_item(cfg, found, show_fleet)
                } else {
                    node_from_blocker(ctx, cfg, ev, b, single_fleet, true, false)
                }
            });
        }
    }

    let node_list: Vec<GraphNode> = nodes.into_values().collect();
    let cycles = mark_cycles(&node_list, &mut edges);
    let title = format!("Blocked-by links · {} issues", node_list.len());
    DepGraph {
        title,
        selected: None,
        nodes: node_list,
        edges,
        cycles,
    }
}

pub(in crate::serve) fn epic_graph(ctx: &Ctx, cfg: &Config, ev: &Log, fleet: &str, epic: &Epic) -> DepGraph {
    let closed_ext = closed_refs(ev);
    let local_closed = local_closed_set(ctx, cfg);
    let replayed = crate::queue::replay(ev, fleet);
    let qmap: BTreeMap<u64, &crate::queue::Item> = replayed.iter().map(|i| (i.issue, i)).collect();
    let children: BTreeSet<u64> = epic.children.iter().map(Member::issue).collect();

    let mut nodes: BTreeMap<String, GraphNode> = BTreeMap::new();
    for m in &epic.children {
        let n = m.issue();
        let id = node_id(fleet, n);
        let mut node = node_from_known(ctx, cfg, ev, fleet, n, false, false, false);
        if matches!(m, Member::Merged { .. }) {
            node.stage = "merged".into();
            node.tone = "done".into();
        } else if matches!(m, Member::Dropped { .. }) {
            node.tone = "mute".into();
            node.dim = true;
        }
        nodes.insert(id, node);
    }

    let mut edges: Vec<GraphEdge> = vec![];
    let mut edge_seen: BTreeSet<(String, String)> = BTreeSet::new();

    for &child in &children {
        let Some(qi) = qmap.get(&child) else { continue };
        let to_id = node_id(fleet, child);
        for b in item_blockers(cfg, ev, &closed_ext, &local_closed, fleet, qi) {
            let inside = b.fleet.as_deref() == Some(fleet) && children.contains(&b.issue);
            if !inside && !b.open {
                continue;
            }
            let from_id = ext_id(&b);
            if edge_seen.insert((from_id.clone(), to_id.clone())) {
                edges.push(GraphEdge {
                    from: from_id.clone(),
                    to: to_id.clone(),
                    cycle: false,
                });
            }
            if !inside {
                nodes
                    .entry(from_id)
                    .or_insert_with(|| node_from_blocker(ctx, cfg, ev, &b, Some(fleet), true, false));
            }
        }
    }

    let node_list: Vec<GraphNode> = nodes.into_values().collect();
    let cycles = mark_cycles(&node_list, &mut edges);
    let title = format!("Dependencies · #{} {}", epic.parent, epic.title)
        .trim_end()
        .to_string();
    DepGraph {
        title,
        selected: None,
        nodes: node_list,
        edges,
        cycles,
    }
}

struct Walk<'a> {
    ctx: &'a Ctx,
    cfg: &'a Config,
    ev: &'a Log,
    closed_ext: BTreeSet<String>,
    local_closed: BTreeSet<(String, u64)>,
    nodes: BTreeMap<String, GraphNode>,
    edges: Vec<GraphEdge>,
    seen: BTreeSet<(String, String)>,
}

impl Walk<'_> {
    fn link(&mut self, from: &str, to: &str) {
        if self.seen.insert((from.to_string(), to.to_string())) {
            self.edges.push(GraphEdge {
                from: from.to_string(),
                to: to.to_string(),
                cycle: false,
            });
        }
    }

    fn upstream(&mut self, fleet: &str, issue: u64, me_id: &str) {
        let (ctx, cfg, ev) = (self.ctx, self.cfg, self.ev);
        let my_q = crate::queue::replay(ev, fleet);
        let Some(qi) = my_q.iter().find(|i| i.issue == issue) else {
            return;
        };
        for b in item_blockers(cfg, ev, &self.closed_ext, &self.local_closed, fleet, qi) {
            let from_id = ext_id(&b);
            self.link(&from_id, me_id);
            let dim = !b.open;
            self.nodes
                .entry(from_id)
                .or_insert_with(|| node_from_blocker(ctx, cfg, ev, &b, Some(fleet), false, dim));
        }
    }

    fn downstream(&mut self, fleet: &str, issue: u64, me_id: &str) {
        let (ctx, cfg, ev) = (self.ctx, self.cfg, self.ev);
        for fname in cfg.fleet.keys() {
            let q = crate::queue::replay(ev, fname);
            for qi in &q {
                if fname == fleet && qi.issue == issue {
                    continue;
                }
                let blockers = item_blockers(cfg, ev, &self.closed_ext, &self.local_closed, fname, qi);
                let blocks_it = blockers
                    .iter()
                    .any(|b| b.fleet.as_deref() == Some(fleet) && b.issue == issue);
                if !blocks_it {
                    continue;
                }
                let to_id = node_id(fname, qi.issue);
                self.link(me_id, &to_id);
                let show_fleet = fname != fleet;
                self.nodes
                    .entry(to_id)
                    .or_insert_with(|| node_from_known(ctx, cfg, ev, fname, qi.issue, show_fleet, false, false));
            }
        }
    }
}

pub(in crate::serve) fn issue_graph(ctx: &Ctx, cfg: &Config, ev: &Log, fleet: &str, issue: u64) -> Option<DepGraph> {
    let me_id = node_id(fleet, issue);
    let mut w = Walk {
        ctx,
        cfg,
        ev,
        closed_ext: closed_refs(ev),
        local_closed: local_closed_set(ctx, cfg),
        nodes: BTreeMap::new(),
        edges: vec![],
        seen: BTreeSet::new(),
    };
    w.upstream(fleet, issue, &me_id);
    w.downstream(fleet, issue, &me_id);
    if w.edges.is_empty() {
        return None;
    }
    let Walk {
        mut nodes, mut edges, ..
    } = w;
    nodes
        .entry(me_id.clone())
        .or_insert_with(|| node_from_known(ctx, cfg, ev, fleet, issue, false, false, false));

    let node_list: Vec<GraphNode> = nodes.into_values().collect();
    let cycles = mark_cycles(&node_list, &mut edges);
    Some(DepGraph {
        title: format!("Dependencies · #{issue}"),
        selected: Some(me_id),
        nodes: node_list,
        edges,
        cycles,
    })
}

pub(in crate::serve) fn diagram_blocks(id: &str, g: &DepGraph) -> Vec<k::Block> {
    let nodes: Vec<k::Node> = g.nodes.iter().map(diagram_node).collect();
    let edges: Vec<k::DiagramEdge> = g
        .edges
        .iter()
        .map(|e| k::DiagramEdge {
            from: e.from.clone(),
            to: e.to.clone(),
        })
        .collect();
    let mut diag = k::Diagram::new("")
        .id(id)
        .title(g.title.as_str())
        .layout(k::DiagramLayout::Layers)
        .nodes(k::Nodes::List(nodes))
        .edges(edges);
    if let Some(sel) = &g.selected {
        diag = diag.selected(sel.as_str());
    }
    let mut out = vec![diag.block()];
    let flags = graph_flags(id, g);
    if !flags.is_empty() {
        out.push(rows_list(&format!("{id}-flags"), flags));
    }
    out
}

fn diagram_node(n: &GraphNode) -> k::Node {
    let look = if n.ghost {
        Some(k::NodeLook::Ghost)
    } else if n.dim {
        Some(k::NodeLook::Dim)
    } else {
        None
    };
    let chips: Vec<String> = n.labels.iter().map(|l| l.name.clone()).collect();
    k::Node {
        id: Some(n.id.clone()),
        label: Some(n.label.clone()),
        state: Some(parse_tone(&n.tone)),
        look,
        chips: (!chips.is_empty()).then_some(chips),
        tap: Some(n.tap.clone()),
        ..k::Node::default()
    }
}

fn graph_flags(id: &str, g: &DepGraph) -> Vec<k::Block> {
    let mut flags: Vec<k::Block> = vec![];
    for (idx, c) in g.cycles.iter().enumerate() {
        let mut r = titled(format!("{id}-cycle-{idx}"), c.label.as_str())
            .subtitle(toned(
                "Each waits on the other; neither can start until one blocker is dropped.",
                k::Tone::Bad,
            ))
            .badge(label("cycle", k::Tone::Bad));
        if let Some(t) = &c.tap {
            r = r.tap(t.clone());
        }
        flags.push(r.block());
    }
    for (idx, n) in g.nodes.iter().filter(|n| n.ghost).enumerate() {
        let r = titled(
            format!("{id}-ghost-{idx}"),
            format!("{} is outside this scope", n.label),
        )
        .subtitle(plain("drawn as a ghost node"))
        .badge(label("ghost", k::Tone::Mute))
        .tap(n.tap.clone());
        flags.push(r.block());
    }
    flags
}
