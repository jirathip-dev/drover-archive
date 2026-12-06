use super::{Fake, FakeShed, OverSsh};
use drover::runner::{Out, Runner};
use serde_json::{json, Value};

/// Runner `r` whose remote `hosts` pass a remote ACP lane's guard: what `r` leaves unscripted there is answered as a synced host with shed's `claude-acp` (the profile's hook; its shed calls reach that host's server through `OverSsh`) and this host's shed lists them (`shed machine ls`).
pub struct Acp<'a, R> {
    pub r: R,
    pub hosts: Vec<(&'a str, &'a FakeShed)>,
}

impl<'a> Acp<'a, OverSsh<'a>> {
    /// `Acp` around `ssh`, on its hosts.
    pub fn over(ssh: OverSsh<'a>) -> Self {
        Acp {
            hosts: ssh.hosts.clone(),
            r: ssh,
        }
    }
}

impl<R: Runner> Acp<'_, R> {
    fn answer(&self, prog: &str, args: &[String]) -> Option<Out> {
        if prog == "shed" && args.iter().map(String::as_str).eq(["machine", "ls", "--json"]) {
            let names: Vec<Value> = self.hosts.iter().map(|(h, _)| json!({"name": h})).collect();
            return Some(out(&json!(names).to_string()));
        }
        let end = args.iter().position(|a| a == "--").filter(|_| prog == "ssh")?;
        let m = args.get(end.checked_sub(1)?)?;
        self.hosts.iter().find(|(h, _)| m == h)?;
        let w = words(args.last()?);
        let w: Vec<&str> = w.iter().map(String::as_str).collect();
        let stdout = match w[..] {
            ["cat", p] if p.ends_with("/settings.json") => settings(),
            [exe, "profiles", "sync", ..] if exe.ends_with("drover") => String::new(),
            _ => return None,
        };
        Some(out(&stdout))
    }
    fn or_acp(&self, prog: &str, args: &[String], o: anyhow::Result<Out>) -> anyhow::Result<Out> {
        match o {
            Ok(o) if o.code == 1 && o.stderr.starts_with("unscripted: ") => Ok(self.answer(prog, args).unwrap_or(o)),
            o => o,
        }
    }
}

impl<R: Runner> Runner for Acp<'_, R> {
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        self.r.cpu_ticks()
    }
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.or_acp(prog, args, self.r.run(prog, args))
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.or_acp(prog, args, self.r.run_in(prog, args, input))
    }
    fn sleep(&self, secs: u64) {
        self.r.sleep(secs);
    }
    fn shed(&self) -> Option<drover::shed::Shed> {
        self.r.shed()
    }
}

/// The exports the last ACP `run` call over ssh to `host` in `f`'s inputs starts its lane with: its `sh -c` line up to the profile copy (`DROVER_*`, env, the secrets file sourced and removed).
pub fn start_line(f: &Fake, host: &str) -> Option<String> {
    let inputs = f.inputs.borrow();
    let to_host = inputs
        .iter()
        .filter(|(l, _)| l.contains(&format!("{host} -- 'shed' 'connect'")));
    let mut runs = to_host.flat_map(|(_, i)| i.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()));
    let run = runs.rfind(|q| q["method"] == "run" && q["params"]["acp"].is_string())?;
    let line = run["params"]["cmd"][2].as_str()?;
    Some(line.split(" && mkdir -p .claude").next()?.to_string())
}

/// Where in `f`'s calls the ssh exchange that carried the last ACP `run` to `host` is.
pub fn start_index(f: &Fake, host: &str) -> Option<usize> {
    let to_host = format!("{host} -- 'shed' 'connect'");
    let inputs = f.inputs.borrow();
    let mine = inputs.iter().filter(|(l, _)| l.contains(&to_host));
    let k = mine
        .collect::<Vec<_>>()
        .iter()
        .rposition(|(_, i)| i.contains("\"method\":\"run\""))?;
    let calls = f.calls.borrow();
    calls
        .iter()
        .enumerate()
        .filter(|(_, c)| c.contains(&to_host))
        .nth(k)
        .map(|x| x.0)
}

fn settings() -> String {
    let hooks: Vec<Value> = ["impl", "rev", "design", "architect", "orchestrator"]
        .iter()
        .map(|f| json!({"type": "command", "command": format!("'/opt/drover/bin/drover' hook --role {f}")}))
        .collect();
    json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": hooks}]}}).to_string()
}

fn out(stdout: &str) -> Out {
    Out {
        stdout: stdout.into(),
        ..Out::default()
    }
}

fn words(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut q, mut any) = (vec![], String::new(), false, false);
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match (q, c) {
            (true, '\'') => q = false,
            (true, c) => cur.push(c),
            (false, '\'') => (q, any) = (true, true),
            (false, '\\') => cur.extend(it.next()),
            (false, ' ') if any => (out.push(std::mem::take(&mut cur)), any = false).1,
            (false, ' ') => {}
            (false, c) => (cur.push(c), any = true).1,
        }
    }
    out.extend(any.then_some(cur));
    out
}
