use crate::events::Event;

/// The event a read of an ended explore run logs, once per run.
pub const READ: &str = "explore-read";

/// When fleet `fleet`'s last explore run was read, none when never.
pub fn last_read(events: &[Event], fleet: &str) -> Option<u64> {
    events
        .iter()
        .rfind(|e| e.kind == READ && e.fleet == fleet)
        .map(|e| e.ts)
}

/// Whose night it is among `fleets`: the one whose last read is oldest, a never-read fleet first, then by name.
pub fn turn<'a>(events: &[Event], fleets: &[&'a str]) -> Option<&'a str> {
    fleets.iter().copied().min_by_key(|f| (last_read(events, f), *f))
}
