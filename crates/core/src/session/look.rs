use crate::runner::Runner;
use crate::shed::proto::{Logged, LsParams, Method, TerminalInfo};
use crate::shed::Wire;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// The one read-only program a host runs a pass: its terminals with only the fields drover reads, and each exited lane's last screen lines and last ACP event.
pub const PROGRAM: &str = r"
const quiet = ['usage', 'session', 'resources']
const kept = (t) => ({
  name: t.name, labels: t.labels, cwd: t.cwd, cmd: [], keep: t.keep, state: t.state,
  exit: t.exit, pid: t.pid, reported: t.reported, resources: t.resources, acp: t.acp, account: t.account,
})
const last = async (t) => {
  const [screen, acp] = await Promise.all([
    shed.read({name: t.name, lines: 5000}).catch(() => null),
    t.acp == null ? Promise.resolve(null) : shed.read({name: t.name, events: true, n: 20}).catch(() => null),
  ])
  const lines = screen == null ? [] : screen.text.split('\n').map((l) => l.trim()).filter((l) => l !== '')
  const said = acp == null ? [] : acp.events.filter((e) => !quiet.includes(e.event))
  return [t.name, {text: screen == null ? null : lines.slice(-3).join('\n'), event: said.at(-1) ?? null}]
}
const terms = await shed.ls({})
const gone = terms.filter((t) => t.state === 'exited' && t.labels.fleet != null)
return {terms: terms.map(kept), words: Object.fromEntries(await Promise.all(gone.map(last)))}
";

/// An exited lane's last words as its host trimmed them: its screen's last lines and its last ACP event.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Said {
    pub text: Option<String>,
    pub event: Option<Logged>,
}

/// One host's sessions as one read gave them; `words` None when its shed has no `script` (each lane's last words are read apart).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub terms: Vec<TerminalInfo>,
    pub words: Option<BTreeMap<String, Said>>,
}

/// Host `r`'s look over wire `w`: `PROGRAM` as one `script`, else (a shed with no `script`, or the program failed) `ls` alone.
pub fn fetch(r: &dyn Runner, w: &Wire) -> Result<Look> {
    let limit = std::time::Duration::from_secs(r.limits().shed_call_secs);
    let scripted = crate::shed::script(r, w, PROGRAM, limit).ok().and_then(|s| s.result);
    if let Some(look) = scripted.and_then(|v| serde_json::from_value::<Look>(v).ok()) {
        return Ok(look);
    }
    let v = crate::shed::call(r, w, Method::Ls, json!(LsParams::default()))?;
    Ok(Look {
        terms: serde_json::from_value(v)?,
        words: None,
    })
}

type Looks = BTreeMap<String, Rc<Look>>;

thread_local! {
    static PASS: RefCell<Option<Looks>> = const { RefCell::new(None) };
}

fn key(r: &dyn Runner, w: &Wire) -> String {
    format!("{:?} {w:?}", r.machine())
}

/// A pass held open: dropping it ends the pass.
#[must_use]
pub struct Held(bool);

impl Drop for Held {
    fn drop(&mut self) {
        if self.0 {
            PASS.set(None);
        }
    }
}

/// A pass until the guard drops: each host's shed is read once (`fetch`) and its reads answered from that, until something acts there.
pub fn open() -> Held {
    Held(PASS.with_borrow_mut(|p| p.is_none() && p.replace(Looks::new()).is_none()))
}

/// Host `r`'s look in a pass, read once; None outside a pass.
pub fn cached(r: &dyn Runner, w: &Wire) -> Option<Result<Rc<Look>>> {
    let k = key(r, w);
    let held = PASS.with_borrow(|p| p.as_ref().map(|p| p.get(&k).cloned()))?;
    if let Some(l) = held {
        return Some(Ok(l));
    }
    Some(fetch(r, w).map(|l| seed(r, w, l)))
}

/// Host `r`'s look: the pass's, else read now.
pub fn now(r: &dyn Runner, w: &Wire) -> Result<Rc<Look>> {
    cached(r, w).unwrap_or_else(|| fetch(r, w).map(Rc::new))
}

/// Keep `look` as host `r`'s for the rest of the pass (a frame its report sent); it is returned shared.
pub fn seed(r: &dyn Runner, w: &Wire, look: Look) -> Rc<Look> {
    let l = Rc::new(look);
    let k = key(r, w);
    PASS.with_borrow_mut(|p| p.as_mut().map(|p| p.insert(k, Rc::clone(&l))));
    l
}

/// Something acted on a shed: every host is read afresh.
pub fn forget() {
    PASS.with_borrow_mut(|p| p.as_mut().map(BTreeMap::clear));
}
