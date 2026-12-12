# Faults (#1648)

**Fault harness.** `crates/serve/tests/faults.rs` runs spawn, prompts, and remote verdict pickup over a
fake link that injects a hung shed server, latency, dropped connections, a vanished host, and over ssh an address
change, a host-key change, a vanished host and a hung call. Each test has an explicit time bound. It runs in the
required `test` check, so every change touching multi-host paths must pass it. A call to this host's shed server
with no answer for `[limits] shed_call_secs` (30 s, plus a `wait`'s own timeout) fails instead of blocking the pass.
