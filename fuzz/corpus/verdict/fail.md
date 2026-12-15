FAIL

- blocking [ac] crates/core/src/done.rs:40: AC 2 is not met
  Proof: spec
  > A deliberately planted panic is found within the cap
  crates/core/src/done.rs:40
- blocking [security] crates/core/src/hook.rs:9: shell injection
  Proof: run
  ```
  drover hook < in.json
  ```
  ```
  allowed
  ```
- blocking [style] a.rs:1: naming
- **follow-up** [docs] README.md:3: stale
