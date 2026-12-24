# Task: copies reload, and cached frames miss, when a copy's assets change

`docs/api.md` promises "a stale frame is never served", but only the copy's HTML bytes go into the frame cache key (`Key` in `crates/studio/src/methods/frames.rs`), and only an HTML change reloads a cached copy player (`Players`). If a copy's stylesheet (`<link rel=stylesheet>`, `@import`), image (`<img src>`, CSS `url(...)`) or font changes on disk, `copy.frame`, `stage.frame` (with a copy twin) and `copy.sequence` can return a stale cached PNG or play a stale player.

1. Write failing tests first, in `crates/studio/tests/api_methods.rs`: `copy.frame` of a temp copy with an external CSS file and an image; change the CSS (e.g. a background colour), and separately the image; the next `copy.frame` must not be `reused` and must show the new pixels. Also cover a cached player: render at t, change an asset, render at another t.
2. Fix: record the local files a copy actually loaded. Find where Blitz / blitz-net resolves `file://` resources (start from `crates/studio/src/raster.rs` and the net provider it builds); prefer capturing the real fetched list over regex-parsing HTML. Put those files' contents (or a cheap stat check that rehashes only on change) into the frame key, and make `Players` reload a player when any of them changed. Keep the hot path cheap.
3. Update the sentence in `docs/api.md` that says the copy's assets are not watched, to describe the new behaviour.
4. CLI output stays byte-identical. Report the timing of a reused `copy.frame` call before and after (it was about 11 ms).
