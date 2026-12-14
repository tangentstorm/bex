# Repository Guidelines

## Project Structure & Module Organization
The Rust crate lives in `src/`, with solver-focused modules such as `swap.rs`, `solve.rs`, and `bdd/` helpers. Example binaries sit in `examples/shell/` and `examples/solve/`. Performance experiments reside in `benches/bench-solve.rs`. Workspace members `api/`, `ffi/`, and `py/` provide the HTTP service, FFI bindings, and Python tools; keep their build outputs in `target/`. Background reading, including design notes, lives under `doc/` and `plans.org`.

## Build, Test, and Development Commands
- `cargo build` compiles the library and binaries for quick validation.
- `cargo run --release --bin bex-shell` launches the interactive shell with optimized settings.
- `cargo test` executes the in-module suites such as `src/test-swap.rs`.
- `cargo test --features slowtests` unlocks exhaustive solver and swarm scenarios.
- `cargo bench` runs `benches/bench-solve.rs` via `bencher` to track regressions.
- `cargo clippy --all-targets --all-features` surfaces lint issues before review.

## Coding Style & Naming Conventions
We intentionally do not auto-format with `rustfmt`; preserve the existing hand-tuned layout, two-space indentation, and column alignment used in solver matches. Functions and modules stay `snake_case`, types and traits use `CamelCase`, and constants remain `UPPER_SNAKE`. Group related helpers near their primary module (for example, scaffolding structs at the bottom of `swap.rs`). Prefer explicit imports and keep doc comments focused on solver intent.

## Testing Guidelines
Unit tests live beside implementations (`test-*.rs` files and `#[cfg(test)]` modules). Name tests after the behavior under scrutiny, e.g., `test_xsdebug` in `test-swap.rs`. Use `cargo test -- --nocapture` when debugging traces. Gate expensive solver sweeps behind the `slowtests` feature and mention any required runtime when requesting review. Record noteworthy benchmark deltas if `cargo bench` exposes regressions.

## Commit & Pull Request Guidelines
Follow the `area: imperative summary` subject style seen in history (`swap: disable validate() checks`). Keep subjects under 72 characters, add details in the body (link issues with `Refs #id`), and explain any solver performance trade-offs. Pull requests should outline affected modules, note API or CLI impacts, and include logs or screenshots when touching the HTTP or shell tooling.

## Tooling Notes
- Do not run `cargo fmt`; formatting is hand-tuned.

## Swarm and methodology rules
This repo follows the [tangentcode methodology](https://github.com/tangentcode/methodology). Work is tracked on the public BEX board: https://github.com/orgs/tangentcode/projects/9 (it also tracks `tangentproofs/turyn`). Issues and their pull requests stay in their own repository.

- **Main branch:** `main`. Workers branch from the latest `main` and push only to their own branch.
- **Roles:** the human owner is Michal. The manager agent for this board is bexbot (product decisions, Triage, briefs, review and merge of Ready pull requests). cornerbot owns host infrastructure. swarmbot owns the swarm services and board onboarding. A restart or deploy of either needs Michal's explicit OK.
- **Workers do not merge, deploy, or resolve review threads.** Never push to `main` or to another worker's branch. Only the manager agent merges, and only the coordinator resolves a review thread after it checks the fix on the current head.
- **Root-cause rule:** fix the first place the system goes wrong, not the symptom. For each review finding, fix the cause and every neighboring case, and add a test for each.
- **No staging environment.** bex is a library with no site, so skip all Staging steps and say so in each pull request body. A pull request with the `human-review` label goes from Auto Review straight to Human Review; Michal approves it by moving the card to Ready. A pull request without the label goes to Ready.
- **Labels:** `human-review` (two human checkpoints: design review in Triage, pull request approval in Human Review), `fast-track`, `slow-track`. Do not invent others. A pull request inherits `human-review` and `fast-track` from the issue it fixes.
- **Automated reviewer:** Codex. Marking a draft pull request ready triggers a review; the swarm posts `@codex review` after later pushes. At most 10 review rounds.
- **Where workers run:** on the shared build machines (tcode for development; build, test, bench, and profiling are also allowed on mentok, darkwing, and proton). Never on Michal's personal computer.
- **Worker status line:** end each turn with one line: `finished, waiting for review`, `waiting on the human for <item>`, or `continuing`. A worker that waits on the human for one part says which other parts can go to review now.
- **Once Codex has passed a pull request, new features go in a new pull request.** Pull request bodies carry no board or deploy status.

### Full test suite
Use a current stable Rust toolchain (some dependencies need rustc 1.88 or newer).

- `cargo test`: the in-crate suites. Required before marking a pull request ready.
- `cargo test --workspace`: also builds and tests `api/`, `ffi/`, and `py/`.
- `cargo test --features slowtests`: the exhaustive solver and swarm scenarios. Say how long it takes when you request review.
- `cargo clippy --all-targets --all-features`: lint check.
- Do not run `cargo fmt`; formatting is hand-tuned.

## Review guidelines
Codex reads this section. When you find one instance of a class below, report every instance of that class in the diff in the same review, so one round finds the whole class.

- Panics on reachable input (`unwrap`, `expect`, `panic!`, indexing) where an error or an empty result is correct.
- Off-by-one and boundary errors in variable, VID, and bit indexing.
- Substitution, swap, or regroup code that assumes distinct VIDs or no aliasing.
- Unused or out-of-range truth-table bits counted as real data.
- A fix without a regression test that fails on the old code.
- Slow tests that are not behind the `slowtests` feature.
