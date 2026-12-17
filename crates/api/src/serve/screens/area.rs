use super::parts::Q;
use crate::serve::{Config, Ctx, Result, Server};
use anyhow::Context;
use blocks_core as k;
use serde_json::Value;

pub(super) struct Req<'a> {
    pub path: &'a str,
    pub q: &'a Q,
    pub paired: bool,
}

pub(super) enum Built {
    Block(k::Block),
    Wire(Value),
}

pub(in crate::serve) enum Who<'a> {
    Device(&'a str),
    Local,
}

impl Who<'_> {
    /// The device's label, or "owner".
    pub fn by(&self) -> &str {
        match self {
            Who::Device(l) => l,
            Who::Local => "owner",
        }
    }

    /// The surface it came through: "web" (a paired device) or "tui".
    pub fn via(&self) -> &'static str {
        match self {
            Who::Device(_) => "web",
            Who::Local => "tui",
        }
    }
}

pub(super) struct Call<'a> {
    pub ctx: &'a Ctx,
    pub cfg: &'a Config,
    pub who: &'a Who<'a>,
    pub name: &'a str,
    pub block: &'a str,
    pub screen: &'a str,
    pub values: &'a Value,
}

impl Call<'_> {
    /// A value as text; "" when absent.
    pub fn s(&self, key: &str) -> String {
        match &self.values[key] {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            x => x.to_string(),
        }
    }

    /// The fleet the action names.
    pub fn fleet(&self) -> String {
        self.s("fleet")
    }

    /// The issue the action names; "no issue" when absent.
    pub fn issue(&self) -> Result<u64> {
        self.s("issue").parse::<u64>().context("no issue")
    }
}

pub(super) enum Answer {
    Said {
        toast: String,
        close: bool,
        gone: Option<String>,
    },
    Whole(Value),
}

impl Answer {
    /// The sheet stays open, no card goes.
    pub fn said(toast: String) -> Answer {
        Answer::Said {
            toast,
            close: false,
            gone: None,
        }
    }

    /// The sheet closes.
    pub fn closing(toast: String) -> Answer {
        Answer::Said {
            toast,
            close: true,
            gone: None,
        }
    }

    /// And this card is removed.
    pub fn gone(self, card: String) -> Answer {
        match self {
            Answer::Said { toast, close, .. } => Answer::Said {
                toast,
                close,
                gone: Some(card),
            },
            whole @ Answer::Whole(_) => whole,
        }
    }
}

pub(super) struct Area {
    /// Its screen at the request's path; `None` when the path is not its own, or the screen has no data.
    pub screen: fn(&Server<'_>, &Ctx, &Req<'_>) -> Option<Built>,
    /// Its answer to the action; `None` when the name is not its own.
    pub action: fn(&Server<'_>, &Call<'_>) -> Option<Result<Answer>>,
    /// Its actions the owner may run though the manifest lists none of them (the thread and host actions).
    pub owner: &'static [&'static str],
}
