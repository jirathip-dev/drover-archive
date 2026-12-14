use crate::json::Json;
use crate::router::Facts;
use crate::Edge;
use anyhow::Result;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

impl Edge {
    pub(crate) fn page(
        &self,
        facts: &Facts<'_>,
        q: &BTreeMap<String, String>,
        paired: bool,
        at: &str,
        now: u64,
    ) -> Result<String> {
        let ver = crate::assets::build();
        let (root, demo) = if self.export.is_some() {
            ("", self.export == Some(true))
        } else {
            ("/", false)
        };
        let msg = q.get("msg").map_or(String::new(), |m| {
            let bad = m.starts_with("REFUSED") || m.starts_with("error");
            format!("<p class=\"msg {}\">{}</p>", if bad { "r" } else { "g" }, esc(m))
        });
        let msg = if demo {
            "<p class=\"msg a\">Demo with fake data. Install drover to run your own.</p>".to_string()
        } else if !paired && self.pairb() && facts.others() {
            msg + "<p class=m>Safari and the home-screen app pair separately</p>"
        } else {
            msg
        };
        let name = facts.theme();
        let th = serde_json::to_string(&name)?.replace('<', "\\u003c");
        let (first, sd) = self.schemes(&name);
        let pl = facts.layout().replace('<', "\\u003c");
        let (home, manifest) = urls(root.is_empty(), at);
        let badge = if demo {
            "<span class=tag id=demo>demo</span>"
        } else {
            ""
        };
        let ro = self.attrs(facts, paired, root.is_empty(), demo);
        Ok(format!(
            "<!doctype html><html lang=en><head><meta charset=utf-8>\
             <meta name=viewport content=\"width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no,viewport-fit=cover\">\
             <meta name=theme-color content=\"#1f2a38\"><meta name=apple-mobile-web-app-capable content=yes>\
             <link rel=manifest href={manifest}><link rel=icon href={root}icon-192.png?v={ver:08x}><link rel=apple-touch-icon href={root}icon-180.png?v={ver:08x}>\
             <title>drover</title><style id=sch>{first}</style><link rel=stylesheet href={root}a/{ver:08x}/board.css>\
             <script>let h=document.documentElement,m=new URLSearchParams(location.search).get('theme');try{{m=m||localStorage.theme}}catch(e){{}}h.dataset.theme=m||{th};\
             let SD={sd},PL={pl},sb;try{{sb=localStorage.sb}}catch(e){{}}if(sb)document.getElementById('sch').textContent=sb{home}</script></head>\
             <body data-ts={now}{ro}><header><b>drover</b>{badge}<i id=dot class=a></i>\
             <button id=scb type=button aria-pressed=false aria-label=\"scene mode\"><span>scene</span></button><button id=hlt type=button hidden></button>\
             <button id=rf type=button aria-label=refresh>↻</button><button id=sysb type=button aria-haspopup=dialog aria-label=settings>⚙</button><button type=button class=pairb>pair</button></header>\
             <div id=strip><span id=ld hidden><i>↻</i> loading</span><span id=stale hidden></span></div>{msg}<div id=pairp hidden></div><p id=toast hidden></p>\
             <div id=cards></div><main></main><nav></nav><div id=sheet hidden><div class=sp><p class=sh></p><div class=sb></div></div></div><div id=confirm hidden></div>\
             <script type=module src={root}a/{ver:08x}/board.js></script></body></html>\n"
        ))
    }

    fn attrs(&self, facts: &Facts<'_>, paired: bool, rootless: bool, demo: bool) -> String {
        let live = self.addr.is_some() && self.export.is_none();
        let key = (live && paired).then(|| facts.key()).flatten();
        format!(
            "{}{}{}{}{}",
            if self.addr.is_some() { "" } else { " data-ro=1" },
            if rootless { " data-root=\"\"" } else { "" },
            if demo { " data-demo=1" } else { "" },
            key.map_or(String::new(), |k| format!(" data-key={k}")),
            if live && !paired { " data-pair=1" } else { "" }
        )
    }

    fn schemes(&self, name: &str) -> (String, String) {
        let names = crate::theme::BUILT
            .iter()
            .copied()
            .chain([name])
            .collect::<BTreeSet<_>>();
        let clean = json!({"light": "clean-light", "dark": "clean-dark"});
        let def: BTreeMap<_, serde_json::Value> = names.iter().map(|n| (*n, clean.clone())).collect();
        let all = crate::theme::schemes(&self.config_dir).0;
        let block = |want: &serde_json::Value| {
            let s = want
                .as_str()
                .and_then(|n| all.get(n))
                .or_else(|| all.get("github-dark"));
            let b = serde_json::to_value(s).unwrap_or_default();
            let tokens = b
                .at("tokens")
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| format!("{k}:{};", v.as_str().unwrap_or_default()));
            format!(
                ":root{{{}color-scheme:{}}}",
                tokens.collect::<String>(),
                b.at("color-scheme").as_str().unwrap_or("dark")
            )
        };
        let first = match def.get(name).unwrap_or(&serde_json::Value::Null) {
            d @ serde_json::Value::Object(_) => {
                format!(
                    "{}@media(prefers-color-scheme:dark){{{}}}",
                    block(&d["light"]),
                    block(&d["dark"])
                )
            }
            d => block(d),
        };
        let sd = json!({"t": def, "s": all}).to_string().replace('<', "\\u003c");
        (first, sd)
    }

    fn pairb(&self) -> bool {
        self.addr.is_some() && self.export.is_none()
    }
}

fn urls(rootless: bool, at: &str) -> (String, &'static str) {
    if rootless {
        return (String::new(), "manifest.webmanifest");
    }
    let home =
        format!(";if(location.pathname!=='{at}')history.replaceState(null,'','{at}'+location.search+location.hash)");
    (home, "/play/manifest.webmanifest")
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
