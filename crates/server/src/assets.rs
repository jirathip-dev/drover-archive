use crate::json::Json;

pub(crate) const JSON: &str = "application/json; charset=utf-8";
pub(crate) const HTML: &str = "text/html; charset=utf-8";
pub(crate) const SW: &str = include_str!("../assets/sw.js");
pub(crate) const AUDIT: &str = include_str!("../assets/ui-audit.js");

macro_rules! scheme {
    ($n:literal) => {
        ($n, include_str!(concat!("../assets/schemes/", $n, ".json")))
    };
}
const SCHEMES: [(&str, &str); 14] = [
    scheme!("bush-dark"),
    scheme!("bush-light"),
    scheme!("dracula"),
    scheme!("farm"),
    scheme!("farm-light"),
    scheme!("garden-dark"),
    scheme!("garden-light"),
    scheme!("github-dark"),
    scheme!("gruvbox"),
    scheme!("kitchen"),
    scheme!("kitchen-light"),
    scheme!("nord"),
    scheme!("paper"),
    scheme!("solarized-dark"),
];

pub(crate) fn schemes() -> impl Iterator<Item = (String, Vec<u8>)> {
    let c = clean();
    let pinned = ["light", "dark"].map(|m| (format!("clean-{m}"), serde_json::to_vec(c.at(m)).unwrap_or_default()));
    SCHEMES
        .iter()
        .map(|(n, j)| ((*n).to_string(), j.as_bytes().to_vec()))
        .chain(pinned)
}

pub(crate) fn clean() -> serde_json::Value {
    let p = serde_json::from_str::<serde_json::Value>(include_str!("../assets/theme/clean.json")).unwrap_or_default();
    serde_json::json!({
        "light": p.at("schemes").at("light"),
        "dark": p.at("schemes").at("dark"),
        "style": p.at("style"),
    })
}

macro_rules! th {
    ($d:literal, $f:literal, $t:expr) => {
        (
            concat!("themes/", $f),
            $t,
            include_bytes!(concat!("../assets/", $d, $f)),
        )
    };
}
pub(crate) const ASSETS: &[(&str, &str, &[u8])] = &[
    ("board.js", "text/javascript", include_bytes!("../web/dist/board.js")),
    ("board.css", "text/css", include_bytes!("../web/dist/board.css")),
    ("device.js", "text/javascript", include_bytes!("../web/dist/device.js")),
    th!("packs/", "farm/sprites.svg", SVG),
    th!("packs/", "farm/theme.json", JSON),
    th!("packs/", "kitchen/sprites.svg", SVG),
    th!("packs/", "kitchen/theme.json", JSON),
    th!("packs/", "kitchen/scene.svg", SVG),
    th!("packs/", "kitchen/icon-180.png", PNG),
    th!("packs/", "kitchen/icon-192.png", PNG),
    th!("packs/", "kitchen/icon-512.png", PNG),
    th!("packs/", "garden/sprites.svg", SVG),
    th!("packs/", "garden/theme.json", JSON),
    th!("packs/", "garden/scene.svg", SVG),
    th!("packs/", "garden/icon-180.png", PNG),
    th!("packs/", "garden/icon-192.png", PNG),
    th!("packs/", "garden/icon-512.png", PNG),
    th!("packs/", "bush/sprites.svg", SVG),
    th!("packs/", "bush/theme.json", JSON),
    th!("packs/", "bush/scene.svg", SVG),
    th!("packs/", "bush/icon-180.png", PNG),
    th!("packs/", "bush/icon-192.png", PNG),
    th!("packs/", "bush/icon-512.png", PNG),
    th!("", "terminal/theme.json", JSON),
    th!("", "terminal/icon-180.png", PNG),
    th!("", "terminal/icon-192.png", PNG),
    th!("", "terminal/icon-512.png", PNG),
];
pub(crate) const PNG: &str = "image/png";
pub(crate) const SVG: &str = "image/svg+xml";
const I180: &[u8] = include_bytes!("../assets/icon-180.png");
const I192: &[u8] = include_bytes!("../assets/icon-192.png");
pub(crate) const FILES: &[(&str, &str, &[u8])] = &[
    (
        "manifest.webmanifest",
        "application/manifest+json",
        include_bytes!("../assets/manifest.webmanifest"),
    ),
    ("icon-180.png", "image/png", I180),
    ("icon-192.png", "image/png", I192),
    ("icon-512.png", "image/png", include_bytes!("../assets/icon-512.png")),
    ("apple-touch-icon.png", "image/png", I180),
    ("apple-touch-icon-precomposed.png", "image/png", I180),
    ("favicon.ico", "image/png", I192),
];
#[expect(
    long_running_const_eval,
    clippy::indexing_slicing,
    reason = "assets outgrow rustc's const-eval step budget"
)]
pub(crate) const VER: u32 = {
    let (mut h, mut k, mut i) = (0x811c_9dc5u32, 0, 0);
    while k < ASSETS.len() + FILES.len() {
        let b = if k < ASSETS.len() {
            ASSETS[k].2
        } else {
            FILES[k - ASSETS.len()].2
        };
        while i < b.len() {
            let w = if i + 4 <= b.len() {
                u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
            } else {
                u32::from_le_bytes([b[i], 0, 0, 0])
            };
            h = (h ^ w).wrapping_mul(0x0100_0193);
            i += if i + 4 <= b.len() { 4 } else { 1 };
        }
        (k, i) = (k + 1, 0);
    }
    while k < ASSETS.len() + FILES.len() + crate::desk::WEB.len() {
        let n = crate::desk::WEB[k - ASSETS.len() - FILES.len()].2.len().to_le_bytes();
        h = (h ^ u32::from_le_bytes([n[0], n[1], n[2], n[3]])).wrapping_mul(0x0100_0193);
        k += 1;
    }
    h
};

/// The page's build: a hash of every embedded file, sent as `X-Build`.
pub fn build() -> u32 {
    VER
}
