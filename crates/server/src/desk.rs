use crate::assets as built;

pub(crate) const WEB: &[(&str, &str, &[u8])] = &[
    ("blocks.js", "text/javascript", blocks::web::JS.as_bytes()),
    ("blocks.css", "text/css", blocks::web::CSS.as_bytes()),
    ("import.js", "text/javascript", blocks::web::IMPORT.as_bytes()),
    ("scan.js", "text/javascript", blocks::web::SCAN.as_bytes()),
    ("InterVariable.woff2", "font/woff2", blocks::web::INTER),
];

const LAYOUT: &str = include_str!("../assets/desk/layout.json");

pub(crate) fn page(root: &str) -> String {
    let ver = built::build();
    let look = serde_json::json!({ "clean": built::clean() })
        .to_string()
        .replace('<', "\\u003c");
    let contract = blocks::layout::Contract {
        components: &[],
        locked: &[],
    };
    let layout = blocks::layout::check(LAYOUT, &contract)
        .ok()
        .and_then(|l| serde_json::to_string(&l).ok())
        .unwrap_or_default()
        .replace('<', "\\u003c");
    let url = if root == "/" {
        "(s,p)=>p".to_string()
    } else {
        format!("(s,p)=>\"{root}\"+p.slice(1)+(/^\\/screens\\/[^?]*$/.test(p)?\"/index.html\":\"\")")
    };
    format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1,viewport-fit=cover\"><meta name=apple-mobile-web-app-capable content=yes><link rel=manifest href={root}manifest.webmanifest><link rel=icon href={root}icon-192.png?v={ver:08x}><title>drover</title><link rel=stylesheet href={root}a/{ver:08x}/blocks.css></head>\n\
         <body><main id=desk></main><script type=module>import{{mount}}from\"{root}a/{ver:08x}/blocks.js\";import{{start}}from\"{root}a/{ver:08x}/device.js\";\n\
         mount({{root:document.getElementById(\"desk\"),layout:{layout},url:{url},schemes:{look},look:\"clean\"}});start(p=>\"{root}\"+p)</script></body></html>\n"
    )
}
