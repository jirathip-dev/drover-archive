## Security check

This PR changes sensitive files: {files}.

Look for flaws in the changed code that can be reached and exploited: injection, auth bypass, a secret leak,
path traversal, unsafe shell, a missing guard check. Before you write a candidate up, answer three questions:
can outside input reach it, can that input exploit it, what does the attacker gain. Drop a candidate that
cannot be reached.

- Proven: `- blocking [security] file:line: what`, with a `Proof: run` block under it: the command, then its
  output showing the exploit work at this head. `Proof: spec` is refused for `[security]`.
- Not proven: `- follow-up [security] file:line: what`, with your three answers. It never blocks.
- Run a proof only against this worktree's own build, or a server you started on `$DROVER_PORT`: never the
  live `drover serve`, another host or a real secret.
