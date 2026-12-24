# studio: command API wave (+ copy fixes)

Goal: build the command API from docs/api.md (named pipe + `studio call`, chosen by the user), and have SWE fix the inkling copy mismatches in parallel.

## Running
| Task | Model | Branch | Base | State |
|---|---|---|---|---|
| (nothing running) | | | | |

## Done
- c6e3f26: merged pipe security (1847af4). Real hole fixed: OWNER RIGHTS let BUILTIN\Administrators in when an elevated server's pipe is Administrators-owned; SDDL now O:<user>D:P(A;;GA;;;<user>)(A;;GA;;;SY). Authz denies Everyone/AuthUsers/Users/Admins/Anonymous/Guests/Administrator/Guest; anonymous + restricted-token CreateFileW -> 5; second server on same name refused. Full suite on c6e3f26: 177 passed / 0 failed / 1 ignored (exit 0).
- 2aecb79: merged copy asset tracking (c251202, 931962f); resolved conflicts with stage cache in frames.rs + api.md, fixed a borrow in the merge. api_methods on main: 13/13. Reused copy.frame +0.64 ms (1.59 -> 2.23 ms median, stat-only). Worker full suite 169/0/1. Noted flake: film/tests/cli.rs shift test temp-dir PID reuse.
- cfcd1be: merged stage cache (69c3c1d, 13518c6). Uncached stage.frame 160x90: WARP 302 -> 71 ms (4.3x), hardware 378 -> 36 ms (10.5x); reused stage byte-identical to fresh CLI (WARP + hardware). api_methods on main: 9/9. Worker full suite: 169/0/1. Noted: jobs.rs a_failing_job_ends_with_job_failed is racy (job.failed before status update).
- 90508af: merged ProRes .mov probe test (d2b294d). Worker verified: CLI and render.start .mov byte-identical (ProRes 4444 ap4h, bt709, 24 fps, pcm_s24le 48k stereo); frame vs PNG 45.6 dB PSNR, twin diff 0.0000%; supplied WAV sample-exact; cancel over real serve leaves no ffmpeg / no .mov. Hardware (Intel Iris Xe) renders fine: vs WARP 58.1 dB PSNR, SSIM 0.9995, deterministic; stage ~20x faster. Full suite on d2b294d: 166/0/1.
- Previous wave merged: reference capture (60c6507), fast sequences (133747c), sub-pixel layout (1700471).
- cb4a5db: docs/api.md (design) + AGENTS.md doc list.
- 487e0ec: merged copy fixes (arrow corner at pointer, parked start pointer visual-only via ScriptState.pointer_input, stale hover rules + date, button border-box). Whole vs ref-2x 2.410 -> 2.308; frame-0 card 6.17 -> 0.42.
- d05efaf: merged API phase 1 (crates/api, serve pipe+stdio, call, jobs, film.*, twin.score).
- e6436aa: job-started text newline; friendly `t` error (+ test).
- f5f2766: merged API phase 2 (copy.frame, stage.frame, copy.sequence/render.start/sound.bounce jobs). Full suite on f5f2766: 165 passed / 0 failed / 1 ignored (exit 0). Own pipe session: copy.frame wrote then reused (293 ms -> 11 ms); render.start cancelled at 45/816, ffmpeg child gone, no partial mp4; shutdown exit 0.
- Full suite on d05efaf: 158 passed / 0 failed / 1 ignored (exit 0). api + studio API tests on e6436aa all pass.
- Own verification: two-client pipe session (look, apply -> film.changed to both, on-disk edit -> film.changed to both, -32700/-32602, jobs.list, shutdown, server exit 0); `studio call` exits 0/1/2/2.

## Next
- Follow-ups: sound mixes the whole film for any render slice (98.5 s for a 2 s .mov); log the D3D11 adapter; flaky tests (api jobs.rs a_failing_job_ends_with_job_failed race, film cli.rs shift temp dir); pin rust-toolchain (toolchain changed under builds); pipe clients don't authenticate the server; UNC rejection untested.
- Later: shared D3D11 textures, live playback, Odin client codegen.
- User has "a few small things" about the video (deferred by user: later).
- Wave 3 briefs: scratch/studio-wave/wave3/*.md

## Leftover worktrees (merged or empty; remove on request)
- t3-6ba15c29 (wave/reference-capture), t3-54dcfe0b (wave/fast-sequences), t3-e6874164 (wave/subpixel-layout)
- t3-f8bd0c9b (t3/subpixel-layout-paint), t3-0b610220 (t3/fast-copy-sequences-1)
- t3-3ef04dbd, t3-3145dec8 (copy fixes, merged), t3-c7abd092 (wave/api-1, merged), wave/api-2 worktree (merged)
- Unused branches: t3/fast-copy-sequences, t3/inkling-2x-reference-capture, t3/subpixel-layout

## Open PRs
- none (local only)
