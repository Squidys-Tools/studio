# Renderer

Copies render with [Blitz](https://github.com/DioxusLabs/blitz): Stylo for style, Taffy for layout, Parley for text, Vello CPU for paint. Chromium is the fallback for a copy that needs something Blitz cannot do.

## Why Blitz

The bake-off rendered 12 frozen inkling states at 1440×900 ×4 with Blitz, Servo and Chromium, and scored each against screenshots of the live app. Unpatched, Blitz missed by 0.4 to 7.9% of pixels and Servo by 17 to 25% on every card-grid state. Blitz is also a set of crates we can patch, and its paint walk can be filtered into the layers that `docs/copy-format.md` needs.

## Forks

`vendor/` holds our forks as plain source. Commit `615c95b` adds them unmodified, so `git diff 615c95b -- vendor/` shows every change we made. To move to a newer upstream, take that diff and apply it to the new release.

| Fork | Upstream | Role | Our changes |
|---|---|---|---|
| blitz | `56fe76f1` on GitHub | DOM, painting, text | Inline SVG paints with computed `fill`, `stroke` and the related properties. Adds `-webkit-line-clamp`, `text-overflow: ellipsis`, and `::placeholder` on inputs and textareas. |
| stylo | 0.25.0 from crates.io | CSS parsing and the cascade (Firefox's style engine) | Parses `-webkit-line-clamp` in Servo mode. |
| taffy | 0.16.1 from crates.io | Block, flex and grid layout | Flex and grid containers take a size from `aspect-ratio`, as block containers already did. |

Each patch has a regression test in `crates/studio/tests/renderer.rs` with a fixture in `fixtures/renderer/`. Run them with `cargo test --release`. Unoptimized layout is too slow to test.

## Scores

`bun tools/reference/score.ts <states> <out>` renders each captured state and runs `studio twin diff`. Image regions tolerate a 2 px shift, because the remaining image error is sub-pixel placement and resampling, not wrong content. With the patches above:

| | mismatch | SSIM |
|---|---|---|
| worst state (query-partial) | 1.64% | 0.950 |
| typical card grid (rest) | 1.10% | 0.960 |
| detail views | 0.34 to 0.37% | 0.98 |

## Known gaps

- **Text gamma.** Light text on dark backgrounds renders thinner than in Chromium, and accounts for most of the remaining mismatch (about 7% of text pixels).
- **Ellipsis:**
  - It uses the container's font, not the font of the cut-off run.
  - RTL text gets no ellipsis.
  - The string form of `text-overflow` is unsupported.
- **Line clamp:**
  - Inline atoms past the cut still paint.
  - The clamp does not reach into nested blocks.
- **Placeholders:**
  - `:placeholder-shown` does not restyle after an edit.
  - A centred input's placeholder is not centred.
