use super::checkout::Checkout;
use crate::runner::Runner;

/// What a part's command did, before its checkout is checked again.
pub enum Exit {
    Code(i32, String),
    TimedOut(String),
    NoSlot(String),
    NoStart(String),
}

/// The command ran in a checkout that was the run's tree before it and after it; only `place::run` builds one.
pub struct Ran {
    code: i32,
    why: String,
}

impl Ran {
    /// The command's own exit code (124: it timed out twice on this tree).
    pub fn code(&self) -> i32 {
        self.code
    }
    /// The result in words: `exit 1`, the gates that failed, `timed out twice`.
    pub fn why(&self) -> &str {
        &self.why
    }
}

/// Why a part has no result: never red, never a row; the run is tried again.
pub enum Infra {
    Checkout(String),
    NoMachine(String),
    Timeout(String),
}

impl Infra {
    /// The reason, as the run's line and log say it.
    pub fn why(&self) -> &str {
        match self {
            Infra::Checkout(w) | Infra::NoMachine(w) | Infra::Timeout(w) => w,
        }
    }
}

/// A part's result: green or red with the proof it ran, or an infrastructure error.
pub enum Outcome {
    Green(Ran),
    Red(Ran),
    Infra(Infra),
}

/// Run a part in `co` by `cmd` on the Mini: the checkout verified before and after, a first timeout on the tree an infra try (`timed_out` says it had one). Err: it cannot run as written.
pub fn run(
    r: &dyn Runner,
    co: &Checkout,
    timed_out: bool,
    cmd: impl FnOnce() -> Result<Exit, String>,
) -> Result<Outcome, String> {
    let gone = || {
        Outcome::Infra(Infra::Checkout(format!(
            "checkout {} is gone or not its tree",
            co.dir.display()
        )))
    };
    if !co.verify(r) {
        return Ok(gone());
    }
    let exit = cmd()?;
    let (code, why) = match exit {
        Exit::NoSlot(w) | Exit::NoStart(w) => return Ok(Outcome::Infra(Infra::NoMachine(w))),
        Exit::TimedOut(w) if !timed_out => return Ok(Outcome::Infra(Infra::Timeout(w))),
        Exit::TimedOut(w) => (124, format!("{w}: timed out twice")),
        Exit::Code(c, w) => (c, w),
    };
    if !co.verify(r) {
        return Ok(gone());
    }
    let ran = Ran { code, why };
    Ok(if code == 0 {
        Outcome::Green(ran)
    } else {
        Outcome::Red(ran)
    })
}
