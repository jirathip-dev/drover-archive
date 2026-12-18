use std::collections::{BTreeMap, BTreeSet};

/// Why a candidate does not start now: a refusal code and its reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    pub why: String,
}

impl Refusal {
    /// A refusal with `code` and `why`.
    pub fn new(code: &str, why: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            why: why.into(),
        }
    }
}

/// A start that wants a slot now: a queued issue's first start or an in-flight issue's next round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub fleet: String,
    pub n: u64,
    pub first: bool,
    pub turn: usize,
    pub weight: usize,
    pub since: u64,
    pub held: Option<Refusal>,
}

/// One host's start slots: free ones, free ones a first start may take, and each fleet's first starts on it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Host {
    pub name: String,
    pub max: usize,
    pub free: usize,
    pub first_free: usize,
    pub firsts: BTreeMap<String, usize>,
}

/// Everything `plan` reads: the candidates, the shared and per-fleet caps and the hosts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub priority: Vec<String>,
    pub starting: BTreeSet<String>,
    pub candidates: Vec<Candidate>,
    pub total_free: Option<usize>,
    pub flight_free: BTreeMap<String, usize>,
    pub flying: BTreeMap<String, Vec<u64>>,
    pub past_cap: BTreeSet<(String, u64)>,
    pub hosts: Vec<Host>,
    pub fleet_start_max: usize,
}

/// Whether a start of issue `n` takes a new in-flight slot: not when `flying`, its fleet's issues in flight, already holds one.
pub fn takes_slot(flying: &[u64], n: u64) -> bool {
    !flying.contains(&n)
}

/// What the plan does with a candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Admit(String),
    Wait(Refusal),
    Held(Refusal),
}

/// Every candidate in rank order with its decision.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan(pub Vec<(Candidate, Decision)>);

pub(crate) fn rank_key(
    tier: usize,
    first: bool,
    turn: usize,
    weight: usize,
    since: u64,
    n: u64,
) -> (usize, bool, usize, u64, u64) {
    let turn = if first { turn / weight.max(1) } else { 0 };
    (tier, first, turn, since, n)
}

pub(crate) fn host_can_admit(
    free: usize,
    first_free: usize,
    fleet_firsts: usize,
    fleet_start_max: usize,
    first: bool,
) -> (bool, bool) {
    let room = free > 0 && (!first || first_free > 0);
    let capped = first && fleet_firsts >= fleet_start_max;
    (room, capped)
}

/// The total order: `fleet_priority` tier, rounds before first starts, the fleet's turn by weight, the oldest, then names.
pub fn rank(priority: &[String], c: &Candidate) -> (usize, bool, usize, u64, String, u64) {
    let (tier, first, turn, since, n) = rank_key(tier(priority, &c.fleet), c.first, c.turn, c.weight, c.since, c.n);
    (tier, first, turn, since, c.fleet.clone(), n)
}

pub(crate) fn tier(priority: &[String], fleet: &str) -> usize {
    priority.iter().position(|p| p == fleet).unwrap_or(priority.len())
}

fn who(c: &Candidate) -> String {
    format!("{} #{}", c.fleet, c.n)
}

struct Free {
    total: usize,
    flight: BTreeMap<String, usize>,
}

fn holds(s: &Snapshot, c: &Candidate, a: &Candidate) -> bool {
    a.fleet == c.fleet || !s.starting.contains(&a.fleet)
}

fn hosts_for(s: &Snapshot, ahead: &[(Candidate, Decision)], c: &Candidate) -> Vec<Host> {
    let mut hosts = s.hosts.clone();
    for (a, on) in ahead
        .iter()
        .filter(|(a, _)| holds(s, c, a))
        .filter_map(|(a, d)| match d {
            Decision::Admit(on) => Some((a, on)),
            _ => None,
        })
    {
        if let Some(h) = hosts.iter_mut().find(|h| h.name == *on) {
            h.free = h.free.saturating_sub(1);
            h.first_free = h.first_free.saturating_sub(1);
            if a.first {
                *h.firsts.entry(a.fleet.clone()).or_default() += 1;
            }
        }
    }
    hosts
}

fn decide(s: &Snapshot, free: &mut Free, ahead: &[(Candidate, Decision)], c: &Candidate) -> Decision {
    if let Some(r) = &c.held {
        return Decision::Held(r.clone());
    }
    let admitted = |first: bool, on: Option<&str>| -> Vec<String> {
        let took = |d: &Decision| matches!(d, Decision::Admit(h) if on.is_none_or(|o| o == h));
        let mine = |a: &Candidate| (!first || a.first) && (on.is_none() || holds(s, c, a));
        (ahead.iter().filter(|(a, d)| mine(a) && took(d)))
            .map(|(a, _)| who(a))
            .collect()
    };
    let takes = c.first && takes_slot(s.flying.get(&c.fleet).map_or(&[], Vec::as_slice), c.n);
    let capped = takes && !s.past_cap.contains(&(c.fleet.clone(), c.n));
    if capped && free.flight.get(&c.fleet) == Some(&0) {
        return Decision::Held(Refusal::new("IN_FLIGHT_CAP", format!("{} max_in_flight full", c.fleet)));
    }
    if capped && free.total == 0 {
        return Decision::Wait(Refusal::new("IN_FLIGHT_CAP", admitted(true, None).join(", ")));
    }
    let hosts = hosts_for(s, ahead, c);
    let check = |h: &Host| {
        let firsts = h.firsts.get(&c.fleet).copied().unwrap_or(0);
        host_can_admit(h.free, h.first_free, firsts, s.fleet_start_max, c.first)
    };
    let room = |h: &&Host| check(h).0;
    let Some(h) = hosts.iter().find(|h| {
        let (has_room, capped) = check(h);
        has_room && !capped
    }) else {
        if let Some(h) = hosts.iter().find(room) {
            let k = h.firsts.get(&c.fleet).copied().unwrap_or(0);
            let why = format!("{} {} {k}/{} first starts", h.name, c.fleet, s.fleet_start_max);
            return Decision::Held(Refusal::new("SPAWN_PENDING", why));
        }
        let by = hosts.iter().find_map(|h| {
            let a = admitted(false, Some(&h.name));
            a.first().map(|a| format!("waits its turn behind {a} on {}", h.name))
        });
        let full = || {
            (hosts.iter())
                .map(|h| format!("{} {}/{} starting", h.name, h.max - h.free.min(h.max), h.max))
                .collect::<Vec<_>>()
                .join(", ")
        };
        return Decision::Wait(Refusal::new("SPAWN_PENDING", by.unwrap_or_else(full)));
    };
    if takes {
        free.total = free.total.saturating_sub(1);
        if let Some(f) = free.flight.get_mut(&c.fleet) {
            *f = f.saturating_sub(1);
        }
    }
    Decision::Admit(h.name.clone())
}

/// The one-pass greedy walk over every candidate in rank order: a self-only refusal holds back nobody, a free slot goes to the best candidate that can use it.
pub fn plan(s: &Snapshot) -> Plan {
    let mut order: Vec<&Candidate> = s.candidates.iter().collect();
    order.sort_by_cached_key(|c| rank(&s.priority, c));
    let mut free = Free {
        total: s.total_free.unwrap_or(usize::MAX),
        flight: s.flight_free.clone(),
    };
    let mut out: Vec<(Candidate, Decision)> = vec![];
    for c in order {
        let d = decide(s, &mut free, &out, c);
        out.push((c.clone(), d));
    }
    Plan(out)
}

impl Plan {
    /// The decision on `fleet` #`n`.
    pub fn decision(&self, fleet: &str, n: u64) -> Option<&Decision> {
        let me = |c: &&(Candidate, Decision)| c.0.fleet == fleet && c.0.n == n;
        self.0.iter().find(me).map(|c| &c.1)
    }

    /// `fleet` #`n` gets a slot now.
    pub fn admits(&self, fleet: &str, n: u64) -> bool {
        matches!(self.decision(fleet, n), Some(Decision::Admit(_)))
    }

    pub(crate) fn firsts_ahead(&self, fleet: &str, n: u64) -> Vec<String> {
        let me = |c: &Candidate| c.fleet == fleet && c.n == n;
        let ahead = self.0.iter().take_while(|c| !me(&c.0));
        ahead
            .filter(|(c, d)| c.first && c.fleet != fleet && matches!(d, Decision::Admit(_)))
            .map(|(c, _)| who(c))
            .collect()
    }

    /// `fleet` #`n`'s place among the starts that wait for or take a slot, and `line K on every host`, with who it waits behind.
    pub fn place(&self, fleet: &str, n: u64) -> Option<(usize, String)> {
        let me = |c: &Candidate| c.fleet == fleet && c.n == n;
        let at = self.0.iter().position(|c| me(&c.0))?;
        let mine = self.0.get(at)?;
        if !matches!(&mine.1, Decision::Wait(r) if r.code == "SPAWN_PENDING") {
            return None;
        }
        let lined = |d: &Decision| matches!(d, Decision::Admit(_) | Decision::Wait(_));
        let ahead: Vec<&Candidate> = (self.0.get(..at).unwrap_or_default().iter())
            .filter(|c| lined(&c.1))
            .map(|c| &c.0)
            .collect();
        let k = ahead.len() + 1;
        let behind = ahead.last().map_or(String::new(), |a| format!(", behind {}", who(a)));
        Some((k, format!("line {k} on every host{behind}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(fleet: &str, n: u64, since: u64) -> Candidate {
        Candidate {
            fleet: fleet.into(),
            n,
            first: true,
            turn: 0,
            weight: 1,
            since,
            held: None,
        }
    }

    fn round(fleet: &str, n: u64, since: u64) -> Candidate {
        Candidate {
            first: false,
            ..first(fleet, n, since)
        }
    }

    fn host(free: usize, firsts: &[(&str, usize)]) -> Host {
        Host {
            name: "local".into(),
            max: 6,
            free,
            first_free: free,
            firsts: firsts.iter().map(|(f, k)| ((*f).to_string(), *k)).collect(),
        }
    }

    fn snap(candidates: Vec<Candidate>, hosts: Vec<Host>, priority: &[&str]) -> Snapshot {
        Snapshot {
            priority: priority.iter().map(|p| (*p).to_string()).collect(),
            candidates,
            total_free: None,
            flight_free: BTreeMap::new(),
            flying: BTreeMap::new(),
            past_cap: BTreeSet::new(),
            hosts,
            fleet_start_max: 2,
            starting: BTreeSet::new(),
        }
    }

    fn why(p: &Plan, f: &str, n: u64) -> String {
        match p.decision(f, n).unwrap() {
            Decision::Wait(r) | Decision::Held(r) => format!("{} {}", r.code, r.why),
            Decision::Admit(h) => format!("admit {h}"),
        }
    }

    #[test]
    fn priority_takes_the_one_free_start_slot_with_no_in_flight_total() {
        let c = vec![first("a", 1, 10), first("b", 2, 30), first("z", 3, 5)];
        let p = plan(&snap(c, vec![host(1, &[])], &["b", "a"]));
        assert!(p.admits("b", 2));
        assert_eq!(why(&p, "a", 1), "SPAWN_PENDING waits its turn behind b #2 on local");
        assert_eq!(why(&p, "z", 3), "SPAWN_PENDING waits its turn behind b #2 on local");
    }

    #[test]
    fn a_fleet_at_its_fleet_start_max_never_blocks_a_lower_ranked_fleet() {
        let c = vec![first("a", 3, 10), first("b", 1, 20)];
        let p = plan(&snap(c, vec![host(4, &[("a", 2)])], &["a"]));
        assert_eq!(why(&p, "a", 3), "SPAWN_PENDING local a 2/2 first starts");
        assert!(matches!(p.decision("a", 3), Some(Decision::Held(_))));
        assert!(p.admits("b", 1));
    }

    #[test]
    fn a_capped_or_blocked_priority_fleet_reserves_no_shared_in_flight_slot() {
        let mut blocked = first("a", 21, 1);
        blocked.held = Some(Refusal::new("SERIAL_BUSY", "g: a #1"));
        let c = vec![first("a", 20, 1), blocked, first("b", 1, 50), first("b", 2, 50)];
        let mut s = snap(c, vec![host(6, &[])], &["a"]);
        s.total_free = Some(2);
        s.flight_free.insert("a".into(), 0);
        let p = plan(&s);
        assert_eq!(why(&p, "a", 20), "IN_FLIGHT_CAP a max_in_flight full");
        assert_eq!(why(&p, "a", 21), "SERIAL_BUSY g: a #1");
        assert!(p.admits("b", 1) && p.admits("b", 2));
    }

    #[test]
    fn two_fleets_on_a_shared_cap_never_wait_on_each_other() {
        let c = vec![first("a", 1, 20), first("b", 2, 10)];
        let mut s = snap(c, vec![host(6, &[])], &[]);
        s.total_free = Some(1);
        let p = plan(&s);
        assert!(p.admits("b", 2));
        assert_eq!(why(&p, "a", 1), "IN_FLIGHT_CAP b #2");
        let mut flipped = s.clone();
        flipped.candidates.reverse();
        assert_eq!(plan(&flipped), p);
    }

    #[test]
    fn a_priority_fleets_first_start_goes_before_an_unlisted_round_and_its_own_round_before_its_start() {
        let c = vec![round("z", 9, 1), first("a", 1, 5), round("a", 2, 50)];
        let p = plan(&snap(c, vec![host(2, &[])], &["a"]));
        let order: Vec<_> = p.0.iter().map(|(c, _)| (c.fleet.as_str(), c.n)).collect();
        assert_eq!(order, [("a", 2), ("a", 1), ("z", 9)]);
        assert!(p.admits("a", 2) && p.admits("a", 1));
        assert_eq!(why(&p, "z", 9), "SPAWN_PENDING waits its turn behind a #2 on local");
    }

    #[test]
    fn a_fleet_with_a_start_still_coming_up_holds_no_slot_another_fleets_start_fits() {
        let c = vec![first("a", 2, 1), round("a", 9, 1), first("b", 5, 50)];
        let mut s = snap(c, vec![host(1, &[("a", 1)])], &["a"]);
        s.starting.insert("a".into());
        let p = plan(&s);
        assert!(p.admits("b", 5), "{}", why(&p, "b", 5));
        let order: Vec<_> = p.0.iter().map(|(c, _)| (c.fleet.as_str(), c.n)).collect();
        assert_eq!(order, [("a", 9), ("a", 2), ("b", 5)]);
        assert_eq!(why(&p, "a", 2), "SPAWN_PENDING waits its turn behind a #9 on local");
        s.hosts = vec![host(2, &[("a", 2)])];
        let p = plan(&s);
        assert_eq!(why(&p, "a", 2), "SPAWN_PENDING local a 2/2 first starts");
        assert!(p.admits("a", 9) && p.admits("b", 5), "{}", why(&p, "b", 5));
        s.hosts = vec![host(1, &[("a", 1)])];
        s.starting.clear();
        let p = plan(&s);
        assert_eq!(why(&p, "b", 5), "SPAWN_PENDING waits its turn behind a #9 on local");
    }

    #[test]
    fn a_waiting_start_is_placed_behind_the_one_ranked_just_ahead() {
        let c = vec![first("a", 1, 1), round("a", 21, 9)];
        let p = plan(&snap(c, vec![host(0, &[])], &[]));
        assert_eq!(p.place("a", 21), Some((1, "line 1 on every host".into())));
        assert_eq!(p.place("a", 1), Some((2, "line 2 on every host, behind a #21".into())));
    }
}
