macro_rules! scheme {
    ($n:literal) => {
        ($n, include_str!(concat!("../../assets/schemes/", $n, ".json")))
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

pub(super) fn schemes() -> impl Iterator<Item = (String, Vec<u8>)> {
    SCHEMES.iter().map(|(n, j)| ((*n).to_string(), j.as_bytes().to_vec()))
}
