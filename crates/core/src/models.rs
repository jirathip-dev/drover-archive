use crate::config::{Account, Config, Role};
use crate::gate::refused;
use crate::runner::Runner;
use crate::shed::proto::SeenModels;
use anyhow::Result;

/// shed's `models.ls` answer, read once per command or screen; why not, when shed is down or too old to answer it.
#[derive(Debug, Clone)]
pub struct Seen(std::result::Result<Vec<SeenModels>, String>);

/// Where an agent's model list came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Shed { age_secs: u64, account: String },
    NoRecord,
    Fleet(String),
    NoAgent,
}

/// The models one agent offers on one account, in shed's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub agent: String,
    pub models: Vec<String>,
    pub source: Source,
}

/// The ACP agent role `r` of fleet `fleet` runs: its own, its harness's adapter, else the fleet runtime's.
pub fn agent(cfg: &Config, fleet: &str, r: &Role) -> Option<String> {
    (r.agent.clone())
        .or_else(|| crate::providers::get(&r.harness).acp().map(Into::into))
        .or_else(|| cfg.shed_for(fleet)?.acp)
}

impl Seen {
    /// `models.ls` on runner `r`'s host.
    pub fn read(r: &dyn Runner) -> Seen {
        Seen(crate::shed::models(r).map_err(|e| format!("{e:#}")))
    }

    /// What `agent` offers on `account` (its freshest record on `auto` or an account shed has none for); fleet.toml's `models` while shed cannot say.
    pub fn offer(&self, cfg: &Config, agent: Option<&str>, account: &Account) -> Offer {
        let Some(agent) = agent else {
            return Offer {
                agent: String::new(),
                models: vec![],
                source: Source::NoAgent,
            };
        };
        let all = match &self.0 {
            Ok(all) => all,
            Err(why) => {
                return Offer {
                    agent: agent.into(),
                    models: cfg.models.clone(),
                    source: Source::Fleet(why.clone()),
                }
            }
        };
        let mine = || all.iter().filter(|s| s.agent == agent);
        let named = |s: &&SeenModels| matches!(account, Account::Named(n) if *n == s.account);
        let rec = mine().find(named).or_else(|| mine().min_by_key(|s| s.age_secs));
        Offer {
            agent: agent.into(),
            models: rec.map_or_else(Vec::new, |s| s.models.iter().map(|m| m[0].clone()).collect()),
            source: rec.map_or(Source::NoRecord, |s| Source::Shed {
                age_secs: s.age_secs,
                account: s.account.clone(),
            }),
        }
    }

    /// What role `role` of fleet `fleet` (as `r`) can pick.
    pub fn for_role(&self, cfg: &Config, fleet: &str, role: &str, r: &Role) -> Offer {
        self.offer(cfg, agent(cfg, fleet, r).as_deref(), &cfg.account(fleet, role))
    }

    /// Every model fleet `fleet`'s roles' agents offer, in shed's order, each once.
    pub fn fleet(&self, cfg: &Config, fleet: &str) -> Vec<String> {
        let mut all: Vec<String> = vec![];
        for (name, r) in cfg.fleet.get(fleet).into_iter().flat_map(|f| &f.role) {
            for m in self.for_role(cfg, fleet, name, r).models {
                if !all.contains(&m) {
                    all.push(m);
                }
            }
        }
        all
    }
}

impl Offer {
    /// Whether a list says which models the agent takes: shed's record of them, or fleet.toml's while shed cannot say.
    pub fn listed(&self) -> bool {
        matches!(self.source, Source::Shed { .. } | Source::Fleet(_)) && !self.models.is_empty()
    }

    /// `BAD_VALUE` unless `model` is one the agent offers, naming the agent and its list, or why there is none.
    pub fn check(&self, model: &str) -> Result<()> {
        if self.models.iter().any(|m| m == model) {
            return Ok(());
        }
        let (a, all) = (&self.agent, &self.models);
        let why = match &self.source {
            Source::NoAgent => format!("model {model:?}: the role runs no ACP agent"),
            Source::NoRecord => format!(
                "model {model:?}: shed has no models record for agent {a} yet; its next session or shed's daily probe makes one (`shed models ls`)"
            ),
            Source::Fleet(why) => {
                format!("model {model:?} is not in fleet.toml's `models` {all:?} for agent {a} (shed's models.ls: {why})")
            }
            Source::Shed { age_secs, account } => format!(
                "model {model:?} is not one agent {a} offers: shed has {all:?}, recorded {} ago on account {account}",
                crate::events::age(*age_secs)
            ),
        };
        refused("BAD_VALUE", why)
    }
}

/// Doctor's `models` line: `!` while the pickers fall back to fleet.toml's `models`, or while that retired list is still set.
pub fn doctor(cfg: &Config, seen: &Seen) -> Option<String> {
    match &seen.0 {
        Err(why) => Some(format!(
            "! models — shed's models.ls does not answer ({why}): the model pickers use fleet.toml's `models` {:?} → update shed",
            cfg.models
        )),
        Ok(_) if !cfg.models.is_empty() => {
            Some("! models — shed lists each agent's models; fleet.toml's `models` is unused → delete it".into())
        }
        Ok(_) => None,
    }
}
