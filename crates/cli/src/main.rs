fn main() {
    drover::SERVE.set((drover::hooks::serve, drover::serve::export)).ok();
    drover::SERVICE.set(drover_service::main).ok();
    drover::APP.set(drover_chat::main).ok();
    drover::drive::PAST_DEADLINE
        .set(|| {
            drover_core::runner::kill_running();
            drover_core::runner::exit(124);
        })
        .ok();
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
