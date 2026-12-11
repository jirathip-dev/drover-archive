use crate::assets::VER;
use crate::events::Json;
use crate::{devices, Ctx, Edge};
use anyhow::Result;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

impl Edge<'_> {
    pub(crate) fn page(&self, ctx: &Ctx, q: &BTreeMap<String, String>, paired: bool, at: &str) -> Result<String> {
        let msg = q.get("msg").map_or(String::new(), |m| {
            let bad = m.starts_with("REFUSED") || m.starts_with("error");
            format!("<p class=\"msg {}\">{}</p>", if bad { "r" } else { "g" }, esc(m))
        });
        let ro = if self.addr.is_some() { "" } else { " data-ro=1" };
        let (root, demo) = if self.export.is_some() {
            ("", self.export == Some(true))
        } else {
            ("/", false)
        };
        let ro = format!(
            "{ro}{}{}",
            if root.is_empty() { " data-root=\"\"" } else { "" },
            if demo { " data-demo=1" } else { "" }
        );
        let msg = if !paired && self.pairb() && devices::load(ctx).iter().any(|d| d.code.is_none()) {
            msg + "<p class=m>Safari and the home-screen app pair separately</p>"
        } else {
            msg
        };
        let msg = if demo {
            "<p class=\"msg a\">Demo with fake data. Install drover to run your own.</p>".to_string()
        } else {
            msg
        };
        let name = crate::theme::active(ctx);
        let th = serde_json::to_string(&name)?.replace('<', "\\u003c");
        let names = crate::theme::BUILT
            .iter()
            .copied()
            .chain([name.as_str()])
            .collect::<BTreeSet<_>>();
        let clean = json!({"light": "clean-light", "dark": "clean-dark"});
        let def: BTreeMap<_, serde_json::Value> = names.iter().map(|n| (*n, clean.clone())).collect();
        let all = crate::theme::schemes(ctx).0;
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
        let first = match def.get(name.as_str()).unwrap_or(&serde_json::Value::Null) {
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
        let pl = self.places.replace('<', "\\u003c");
        let home = if root.is_empty() {
            String::new()
        } else {
            format!(";if(location.pathname!=='{at}')history.replaceState(null,'','{at}'+location.search+location.hash)")
        };
        let badge = if demo {
            "<span class=tag id=demo>demo</span>"
        } else {
            ""
        };
        let live = self.addr.is_some() && self.export.is_none();
        let key = (live && paired)
            .then(|| crate::webpush::vapid(&ctx.state).ok())
            .flatten()
            .map(|k| {
                base64::Engine::encode(
                    &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                    crate::webpush::public(&k),
                )
            });
        let ro = format!(
            "{ro}{}{}",
            key.map_or(String::new(), |k| format!(" data-key={k}")),
            if live && !paired { " data-pair=1" } else { "" }
        );
        Ok(format!(
            "<!doctype html><html lang=en><head><meta charset=utf-8>\
             <meta name=viewport content=\"width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no,viewport-fit=cover\">\
             <meta name=theme-color content=\"#1f2a38\"><meta name=apple-mobile-web-app-capable content=yes>\
             <link rel=manifest href={root}manifest.webmanifest><link rel=icon href={root}icon-192.png?v={VER:08x}><link rel=apple-touch-icon href={root}icon-180.png?v={VER:08x}>\
             <title>drover</title><style id=sch>{first}</style><link rel=stylesheet href={root}a/{VER:08x}/board.css>\
             <script>let h=document.documentElement,m=new URLSearchParams(location.search).get('theme');try{{m=m||localStorage.theme}}catch(e){{}}h.dataset.theme=m||{th};\
             let SD={sd},PL={pl},sb;try{{sb=localStorage.sb}}catch(e){{}}if(sb)document.getElementById('sch').textContent=sb{home}</script></head>\
             <body data-ts={}{ro}><header><b>drover</b>{badge}<i id=dot class=a></i>\
             <button id=scb type=button aria-pressed=false aria-label=\"scene mode\"><span>scene</span></button><button id=hlt type=button hidden></button>\
             <button id=rf type=button aria-label=refresh>↻</button><button id=sysb type=button aria-haspopup=dialog aria-label=settings>⚙</button><button type=button class=pairb>pair</button></header>\
             <div id=strip><span id=ld hidden><i>↻</i> loading</span><span id=stale hidden></span></div>{msg}<div id=pairp hidden></div><p id=toast hidden></p>\
             <div id=cards></div><main></main><nav></nav><div id=sheet hidden><div class=sp><p class=sh></p><div class=sb></div></div></div><div id=confirm hidden></div>\
             <script type=module src={root}a/{VER:08x}/board.js></script></body></html>\n",
            ctx.now
        ))
    }

    fn pairb(&self) -> bool {
        self.addr.is_some() && self.export.is_none()
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
