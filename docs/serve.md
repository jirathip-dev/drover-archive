# The phone page

`drover serve --addr <host:port>` is one phone page (Home Screen app, works offline with a `last update hh:mm`
line). `--read-only` serves GET only.

Each section is a file in docs/serve/.

`drover serve keys [cmd]` lists outside agents' keys (name, scope, made, last used, state); its `cmd` is
`add <name> [--act]` (the secret is printed once, only its hash is kept; a reused name is `KEY_EXISTS`) or
`revoke <name>` (the key stops at once).
