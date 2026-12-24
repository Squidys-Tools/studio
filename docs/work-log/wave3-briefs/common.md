## Context (read first)
Repo: `<repo>` (local only, no remote, default branch `main`, base commit `f5f2766`). You are in a git worktree of it on your own branch. Read `AGENTS.md`, `docs/api.md` (the command API: `studio serve` on `\.\pipe\studio`, `studio call`, jobs), and the code you touch before editing.

studio is a Rust workspace (`crates/api`, `crates/studio`, `crates/stage` = D3D11 film renderer, `crates/film`, `crates/sound`, `vendor/` = Blitz/Stylo/Taffy forks). Copies are HTML/CSS stand-ins for app UI rendered by Blitz; `stage` films them in a 3D scene.

## Rules
- Windows, Rust target `x86_64-pc-windows-gnu` only. Never install or select MSVC. Never install global tools; ffmpeg/ffprobe are already on PATH.
- Tests: `cargo test --release` (debug is too slow). Run the focused tests for what you touch, then `cargo test --release --workspace --offline --locked` once at the end. If rustc fails with `STATUS_DLL_INIT_FAILED`, just rerun.
- Scratch output goes in `.scratch/` in the worktree (ignored) or `<scratch>\studio-wave\wave3\<your-task>\`. Commit no screenshots, user data or machine paths.
- Start servers detached, record their PID, stop only those PIDs. Never kill by name or pattern.
- Change only what your task asks. Keep CLI output byte-identical unless the task says otherwise. Match the existing code style; comments only where a reader would otherwise break something.
- Commit your work on your branch with clear messages (no push; there is no remote). Do not merge into `main`; the orchestrator reviews and merges.
- Anything you did not actually run, say **NOT VERIFIED**.

## Report (your final message)
1. What you changed and why (files, commits with SHAs, branch name).
2. Exact verification you ran and the numbers (test counts, timings, ffprobe output, etc.).
3. Anything NOT VERIFIED, risks, and follow-ups you noticed but did not do.
