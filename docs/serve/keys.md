# Agent keys (#1657)

`drover serve keys [cmd]` lists outside agents' keys (name, scope, made, last used, state); its `cmd` is
`add <name> [--act]` (the secret is printed once, only its hash is kept; a reused name is `KEY_EXISTS`) or
`revoke <name>` (the key stops at once).
