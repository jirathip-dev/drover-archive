## shed script

#1741: a lookup that needs more than one dependent shed read, or a filter over many results, is one `shed script [--on M] (-f FILE | -)`: the host's shed runs the program (a JavaScript subset, its body an async function) beside the terminals and prints its logs, its result, then `[N calls, M ms]`. A single read stays a plain `shed <verb>`. Run `--check` first on a program you have not run before: it parses and compiles, nothing is called.
Call only reads: `ls`, `get`, `read`, `wait`, `machine.stats`, `machine.ls`, `agents`, `terminal.procs`. An acting method is refused without the server's `[script]` guard; a lane never asks for one or works around the refusal. Streams are refused (`NOT_IN_SCRIPT`). The deadline is 60 s, `--timeout` up to 600. The ended lanes, each one's exit code and last 5 screen lines, in one call:

```js
const terms = await shed.ls({})
const ended = terms.filter((t) => t.flow.state === 'exited' || t.flow.state === 'gone')
return Promise.all(ended.map(async (t) => {
  const { text } = await shed.read({ name: t.name, lines: 5 })
  return { name: t.name, exit: t.exit, last: text.split('\n') }
}))
```
