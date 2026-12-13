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
pub(crate) const PLAY_MANIFEST: (&str, &str, &[u8]) = (
    "play/manifest.webmanifest",
    "application/manifest+json",
    include_bytes!("../assets/play-manifest.webmanifest"),
);
fn parts() -> impl Iterator<Item = &'static [u8]> {
    ASSETS
        .iter()
        .chain(FILES)
        .chain(crate::desk::WEB)
        .chain(std::iter::once(&PLAY_MANIFEST))
        .map(|f| f.2)
}

fn hash<'a>(parts: impl Iterator<Item = &'a [u8]>) -> u32 {
    let mut h = std::hash::DefaultHasher::new();
    parts.for_each(|b| std::hash::Hash::hash(b, &mut h));
    let [a, b, c, d, ..] = std::hash::Hasher::finish(&h).to_le_bytes();
    u32::from_le_bytes([a, b, c, d])
}

/// The page's build: a hash of every embedded file, sent as `X-Build`.
pub fn build() -> u32 {
    static VER: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *VER.get_or_init(|| hash(parts()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_build_changes_when_any_embedded_file_changes() {
        let all: Vec<Vec<u8>> = super::parts().map(<[u8]>::to_vec).collect();
        let n = super::ASSETS.len() + super::FILES.len() + crate::desk::WEB.len() + 1;
        assert_eq!(all.len(), n);
        assert_eq!(super::build(), super::hash(all.iter().map(Vec::as_slice)));
        for i in 0..n {
            let mut changed = all.clone();
            if let Some(f) = changed.get_mut(i) {
                f.push(b'\n');
            }
            assert_ne!(
                super::build(),
                super::hash(changed.iter().map(Vec::as_slice)),
                "file {i}"
            );
        }
    }
}
