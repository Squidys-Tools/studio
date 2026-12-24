# studio copy-fixes status

## Goal
Fix the five inkling-copy/reference mismatches in worktree `t3-3ef04dbd-800e6bffc3f15a2f`, branch `wave/copy-fixes`, with local grouped commits only.

## Done
- Verified base `1700471098b3fc81fc84e5137220f54e0abefb7f`.
- Rendered 617-frame baseline to `before-frames` (exit 0; 44,919 ms; 375 unique frames).
- Baseline `studio twin score` saved in `score-before.json` / `score-before.stderr`: whole mean 2.409734, worst 61.062518 at frame 308; sidebar crop mean 4.729356.
- Baseline visual/numeric crop comparison confirmed: missing centred cursor at frame 0, arrow hotspot offset, add-tile hover fill at frame 300, `Jul 30, 2025` vs `Jul 30`, footer rows/icons about 2 CSS px high.
- Diagnosed sidebar layout fault as Blitz UA sizing: `<button>` was content-box, making the Settings row 38 px instead of Chromium/spec 36 px and pushing the footer grid up.

## Current edits (not yet verified)
- Player arrow sprite origin now matches the real twin and unscripted pointer rests at viewport centre; playback regression tests updated/added.
- `fixtures/film/inkling.film.json` now starts pointer at `[720,450]`; film regression assertion added.
- Copy date text shortened in all three frozen fragments; AddTile `.is-hover` fill rules removed in all three embedded stylesheet copies.
- Blitz default CSS now uses border-box sizing for spec-covered buttons/selects/inputs; renderer fixture/test added.

## Done after resume
- After render exit 0: 617 frames in 27,311 ms, 374 unique.
- After whole-frame score: mean 2.317 vs baseline 2.410; sidebar crop mean 0.393 vs 4.729.
- Focused before/after crop scores and `contact-sheet.png` are in this scratch folder.
- Full `cargo test --release` exit 0; all binaries passed.
- Commits on `wave/copy-fixes`: `6dacf87`, `9e16aad`, `e318e09`.

## Next
- Final report to parent thread.

## Open PRs
None; explicitly not requested.
