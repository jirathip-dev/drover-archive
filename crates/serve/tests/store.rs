use crate::common;
use common::*;
use std::io::{Read, Write};

fn setup(name: &str) -> drover::Ctx {
    let d = tmpdir(name);
    let cfg = CONFIG.replace(
        "[fleet.sendmeter.role.impl]",
        "[fleet.sendmeter.env]\nAPI_KEY = \"secret:API_KEY\"\n\n[fleet.sendmeter.role.impl]",
    );
    ctx(&d, &cfg)
}

#[test]
fn serve_starts_with_no_secret_store() {
    let c = setup("no-store");
    let r = Fake::default();
    assert!(drover::runner::Runner::secret(&r, "drover/all/X").is_err());
    let (code, out) = run(&c, &r, &["serve"]);
    assert_eq!(code, 1, "{out}");
    assert!(!out.contains("REFUSED"), "{out}");
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    std::thread::spawn(move || drover_serve::serve_on(&c2, &Fake::default(), l, true));
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    s.write_all(b"GET /play HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut page = String::new();
    s.read_to_string(&mut page).unwrap();
    assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
}

#[test]
fn secret_rm_deletes_the_secret_file() {
    let c = setup("secret-rm");
    let f = secret_file(&c, "API_KEY", "v", 0o600);
    assert_eq!(run(&c, &Fake::default(), &["secret", "rm", "all", "API_KEY"]).0, 0);
    assert!(!f.exists());
    let (code, out) = run(&c, &Fake::default(), &["secret", "rm", "all", "../fleet.toml"]);
    assert_eq!(code, 3, "{out}");
    assert!(c.config.exists());
}
