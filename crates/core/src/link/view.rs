use super::frame::{Seen, Worktree};
use crate::config::Config;
use crate::events::Event;
use crate::session::{Session, Sessions};
use crate::Ctx;
use anyhow::Result;

/// What the main host knows of its link: its state, the last frame applied and when it arrived.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostSeen {
    pub host: String,
    pub link: String,
    pub since: u64,
    pub why: Option<String>,
    pub boot: Option<String>,
    pub n: Option<u64>,
    pub heard: Option<u64>,
    pub build: Option<String>,
    pub sample: Option<super::frame::Sample>,
    pub drain: Option<String>,
}

/// The view: this host's last word as `state.db` holds it; never a call to shed.
pub struct View {
    now: u64,
    fresh: u64,
    stale: u64,
    host: (String, Option<HostSeen>),
    lanes: Vec<Seen>,
}

impl View {
    /// The view as `state.db` holds it now.
    pub fn load(ctx: &Ctx, cfg: &Config) -> Result<View> {
        let (rows, lanes) = crate::db::view(&ctx.state)?;
        let name = super::name(cfg);
        let row = rows.into_iter().find(|h| h.host == name);
        let lanes = (lanes.into_iter())
            .filter(|(h, _)| *h == name)
            .filter_map(|(_, json)| serde_json::from_str(&json).ok())
            .collect();
        Ok(View {
            now: ctx.now,
            fresh: 2 * cfg.limits.fast_secs,
            stale: cfg.limits.link_stale_secs,
            host: (name, row),
            lanes,
        })
    }
    fn heard(&self, h: Option<&HostSeen>) -> Result<(), String> {
        let h = h.ok_or("no word from it yet")?;
        let why = || {
            h.why
                .clone()
                .filter(|w| w != super::NO_SERVICE)
                .unwrap_or_else(|| "no word from it yet".into())
        };
        let age = self.now.saturating_sub(h.heard.ok_or_else(why)?);
        if age > self.fresh {
            return Err(format!("no word from it for {}", crate::events::age(age)));
        }
        Ok(())
    }
    fn word(&self, h: Option<&HostSeen>) -> Result<(), String> {
        self.heard(h)?;
        match h.and_then(|h| h.why.clone()) {
            Some(why) if why != super::NO_SERVICE => Err(why),
            _ => Ok(()),
        }
    }
    /// Host `name`'s row: its link's state, since when and why.
    pub fn link(&self, name: &str) -> Option<&HostSeen> {
        self.host.1.as_ref().filter(|_| self.host.0 == name)
    }
    /// Whether host `name`'s link is held open and its last frame came within `link_stale_secs`.
    pub fn live(&self, name: &str) -> bool {
        let fresh = |h: &HostSeen| h.heard.is_some_and(|t| self.now.saturating_sub(t) <= self.stale);
        self.link(name).is_some_and(|h| h.link == "live" && fresh(h))
    }
    /// Whether this host has no fresh word: poll it before reading.
    pub fn stale(&self) -> bool {
        self.word(self.host.1.as_ref()).is_err()
    }
    /// This host's sessions; with no fresh word it answers `Err`, as an unreachable one.
    pub fn sessions(&self) -> Sessions {
        self.listed(true)
    }
    /// This host's sessions as its last frame listed them, however late; with no frame yet, or when its shed could not list them, `Err`.
    pub fn last_word(&self) -> Sessions {
        self.listed(false)
    }
    /// This host's row, as its last frame left it.
    pub fn at(&self) -> Option<&HostSeen> {
        self.host.1.as_ref()
    }
    fn listed(&self, fresh: bool) -> Sessions {
        let row = self.host.1.as_ref();
        let framed = || {
            let h = (row.filter(|h| h.heard.is_some())).ok_or_else(|| "no frame yet".to_string())?;
            h.why.clone().filter(|w| w != super::NO_SERVICE).map_or(Ok(()), Err)
        };
        let got = if fresh { self.word(row) } else { framed() };
        let all = || (self.lanes.iter()).filter_map(|l| l.session.clone().map(Session::from));
        Sessions(got.map(|()| all().collect()))
    }
    /// This host's sessions, as `sessions` lists them.
    pub fn here(&self) -> Result<Vec<Session>, String> {
        self.sessions().0
    }
    /// The worktree spawn `sp` made, as this host last reported it; None when it has no fresh word.
    pub fn worktree(&self, sp: &Event) -> Option<&Worktree> {
        let wt = sp.str("worktree").filter(|_| sp.here())?;
        let w = (self.lanes.iter().filter_map(|l| l.worktree.as_ref())).find(|w| w.path == wt);
        w.filter(|_| self.down().is_none())
    }
    /// Why this host has no fresh word (None: it has).
    pub fn down(&self) -> Option<String> {
        self.heard(self.host.1.as_ref()).err()
    }
    /// Why this host's last report failed (None: it answered, or was never asked).
    pub fn failing(&self) -> Option<String> {
        self.host.1.as_ref()?.why.clone().filter(|w| w != super::NO_SERVICE)
    }
    /// The build this host last reported.
    pub fn build(&self) -> Option<&str> {
        self.host.1.as_ref()?.build.as_deref()
    }
}
