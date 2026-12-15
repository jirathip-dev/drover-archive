fn main() {
    drover_core::SERVE.set((drover_serve::serve, drover_serve::export)).ok();
    let parse_ms = |k| drover_core::config::env(k).and_then(|v| v.parse::<u64>().ok());
    drover_serve::tune_timings(
        parse_ms("DROVER_SERVE_READ_TIMEOUT_MS"),
        parse_ms("DROVER_SERVE_HEARTBEAT_MS"),
        parse_ms("DROVER_SERVE_POLL_MS"),
    );
    let rest: Vec<String> = std::env::args().skip(1).collect();
    let verb: &[&str] = if rest.iter().any(|a| a == "--version") {
        &[]
    } else {
        &["serve"]
    };
    let args = ["drover"]
        .iter()
        .chain(verb)
        .map(|s| (*s).to_string())
        .chain(rest)
        .collect();
    let ctx = drover_core::Ctx::from_env();
    drover_core::records::install(&ctx.state);
    let code = drover_core::main_with(
        args,
        &ctx,
        &drover_core::runner::Bounded::of(&ctx),
        &mut std::io::stdout(),
        &mut std::io::stdin(),
    );
    drover_core::runner::exit(code);
}
