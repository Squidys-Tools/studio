# studio

A standalone, agent-first film studio. A Rust core behind a command API renders HTML/CSS **copies** of app UI with Blitz, films them through a D3D11 renderer, and is driven by an Odin UI. Plans live in `docs/`: `port-plan.md` (what moves where from inkling's `tools/studio`), `copy-format.md` (copies and layers), `renderer.md` (the Blitz forks and their gaps), `film.md` (the film core and its format), `stage.md` (the D3D11 film renderer), `film-cli.md` (the `film` command: reading, checking and editing films as JSON ops), `sound.md` (the deterministic sound core and `studio sound`), and `api.md` (the command API the UI and agents share: `studio serve`, `studio call`).

New here: read `README.md` first. It covers the toolchain, how to build, test and render, what is done and what is left, the flaky tests, and what is not in the repo. `docs/work-log/` has the status notes of past development waves; it is history, not instructions.

## Rules

- Windows only. Rust `x86_64-pc-windows-gnu`; never install or select MSVC.
- `vendor/` holds our Blitz, Stylo and Taffy forks. Edit them in place like our own code; keep each change minimal so it applies to a newer upstream.
- Run tests with `cargo test --release`. Two tests are flaky and pass on rerun: `crates/api/tests/jobs.rs::a_failing_job_ends_with_job_failed` and the film CLI shift test; see `README.md`.
- When a copy renders wrong, fix the renderer, not the copy. Add a fixture in `fixtures/renderer/` and a case in `crates/studio/tests/renderer.rs` that fails without the fix.
- Scratch output goes in `.scratch/`, which is ignored. Commit no captured app screenshots, user data or machine paths.
- Start servers and Electron detached, and stop only the PIDs you started.
- If `rustc` fails with `STATUS_DLL_INIT_FAILED`, rerun it; it is a transient Windows failure.
