fn main() {
    drover::SERVE.set((drover::hooks::serve, drover::serve::export)).ok();
    drover::SERVICE.set(drover::serve::service).ok();
    drover::APP.set(drover_chat::main).ok();
    drover::drive::PAST_DEADLINE
        .set(|| {
            drover_core::runner::kill_running();
            drover_core::runner::exit(124);
        })
        .ok();
    let parse_ms = |k| drover::config::env(k).and_then(|v| v.parse::<u64>().ok());
    drover::serve::tune_timings(
        parse_ms("DROVER_SERVE_READ_TIMEOUT_MS"),
        parse_ms("DROVER_SERVE_HEARTBEAT_MS"),
        parse_ms("DROVER_SERVE_POLL_MS"),
    );
    let ctx = drover::Ctx::from_env();
    let code = drover::main_with(
        std::env::args().collect(),
        &ctx,
        &drover::runner::Bounded::of(&ctx),
        &mut std::io::stdout(),
        &mut std::io::stdin(),
    );
    drover_core::runner::exit(code);
}
