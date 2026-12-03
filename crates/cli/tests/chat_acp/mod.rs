use super::*;

pub fn soon(f: impl Fn() -> bool) -> bool {
    (0..1000).any(|_| f() || (std::thread::sleep(std::time::Duration::from_millis(10)), false).1)
}

pub fn starts_t1(b: &FakeShed) -> usize {
    let t1 = b.starts().into_iter().filter(|p| p["name"] == "orchestrator-t1");
    t1.filter(|p| p["acp"] == "claude-acp" && p["policy"] == "allow")
        .count()
}

pub fn typed(b: &FakeShed, text: &str) -> bool {
    b.sent("orchestrator-t1").iter().any(|t| t == text)
}

pub fn shows_working(c: &drover::Ctx, b: &FakeShed, cookie: &str) {
    b.set("orchestrator-t1", |t| {
        t["reported"] = serde_json::json!({"state": "working"});
    });
    let none = Fake::default();
    let busy = b.on(&none);
    let page = chat(&Server::new(c, &busy, Some(ADDR.into())), cookie, T + 30);
    let t1 = thread(&page, "t1");
    assert_eq!((&t1["state"], &t1["since"]), (&json!("working"), &json!(T)), "{t1}");
}

pub struct Typing<'a>(pub common::fake_shed::Cli<'a>, pub &'a FakeShed);
impl Typing<'_> {
    pub fn esc(&self) -> usize {
        let keys = self.1.all("keys");
        keys.iter()
            .filter(|k| k["name"] == "orchestrator-t1" && k["keys"] == serde_json::json!(["esc"]))
            .count()
    }
}
impl Typing<'_> {
    pub fn esc_before(&self, text: &str) -> Option<usize> {
        let st = self.1.lock();
        let t1 = st.seen.iter().filter(|(_, p)| p["name"] == "orchestrator-t1");
        let mut esc = 0;
        for (m, p) in t1 {
            match m.as_str() {
                "keys" if p["keys"] == serde_json::json!(["esc"]) => esc += 1,
                "send" if p["text"].as_str().is_some_and(|t| t.ends_with(text)) => return Some(esc),
                _ => {}
            }
        }
        None
    }
}
impl drover::runner::Runner for Typing<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        self.0.run(prog, args)
    }
}
