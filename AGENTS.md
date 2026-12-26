# Ribbon

## New worktree

Before the first `cargo` command in a new worktree, run `scripts/warm-target.sh`. It clones the built dependencies of a different worktree into `target/`, and the clone uses no disk space. Then `cargo` compiles only Ribbon.

## Checks

The full check of a change is these two commands:

```sh
cargo clippy --locked --all-targets
cargo test --locked
```

They compile all of the code. Run `cargo build --locked` only when you must have the binary.