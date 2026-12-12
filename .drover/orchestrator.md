## This repo

- #927: drover's screens (`crates/api/src/serve/screens/`) are drover-only: the phone page, the board and the TUI
  draw them, cooee does not. New workflow UI is a screen or a block there, never page code; shared data and actions
  go in `/api/v1`. cooee reaches drover only through the CLI or the MCP door, like any other agent.
- There is no plugin repo: `cooee-drover` is archived, so never file against it, queue it or add it as a fleet.
