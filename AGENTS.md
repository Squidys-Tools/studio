# studio

A standalone, agent-first film studio. A Rust core behind a command API renders HTML/CSS **copies** of app UI with Blitz, films them through a D3D11 renderer, and is driven by an Odin UI. Plans live in `docs/`: `port-plan.md` (what moves where from inkling's `tools/studio`), `copy-format.md` (copies and layers), and `renderer.md` (the Blitz forks and their gaps).

## Rules

- Run `tools/vendor.sh` once after cloning. Never commit `vendor/`; change a fork by committing in `vendor/<name>` and re-exporting `patches/<name>/`.
- Run tests with `cargo test --release`.
- When a copy renders wrong, fix the renderer, not the copy. Add a fixture in `fixtures/renderer/` and a case in `crates/studio/tests/renderer.rs` that fails without the fix.
- Scratch output goes in `.scratch/`, which is ignored. Commit no captured app screenshots, user data or machine paths.
- Start servers and Electron detached, and stop only the PIDs you started.
- If `rustc` fails with `STATUS_DLL_INIT_FAILED`, rerun it; it is a transient Windows failure.
