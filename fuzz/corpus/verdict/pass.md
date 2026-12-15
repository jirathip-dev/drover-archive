# PASS

- follow-up [robustness] crates/core/src/hook.rs:12: unbounded read
- non-blocking [format] reflow the long line

Repro: run

```
cargo test -p drover-core --test x
```

```
test x ... FAILED
```
