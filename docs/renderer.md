# Renderer

Copies render with [Blitz](https://github.com/DioxusLabs/blitz): Stylo for style, Taffy for layout, Parley for text, Vello CPU for paint. Chromium is the fallback for a copy that needs something Blitz cannot do.

## Why Blitz

The bake-off rendered 12 frozen inkling states at 1440×900 ×4 with Blitz, Servo and Chromium, and scored each against screenshots of the live app. Unpatched, Blitz missed by 0.4 to 7.9% of pixels and Servo by 17 to 25% on every card-grid state. Blitz is also a set of crates we can patch, and its paint walk can be filtered into the layers that `docs/copy-format.md` needs.

## Forks

`vendor/` holds our forks as plain source. Commit `615c95b` adds blitz, stylo and taffy unmodified and commit `1aa9257` adds vello_cpu, so `git diff 615c95b -- vendor/` (and `git diff 1aa9257 -- vendor/vello_cpu`) shows every change we made. To move to a newer upstream, take that diff and apply it to the new release.

| Fork | Upstream | Role | Our changes |
|---|---|---|---|
| blitz | `56fe76f1` on GitHub | DOM, painting, text | Inline SVG paints with computed `fill`, `stroke` and the related properties. Adds `-webkit-line-clamp` (including the Chromium `display:-webkit-box; -webkit-box-orient:vertical` form), `text-overflow` (ellipsis or a string, either side, RTL), `:has()` selectors, container queries and container units through a bounded style/layout fixed-point pass, and `text-wrap: balance` for blocks of up to six lines, aligned and justified within the unbalanced line box. Also adds `::placeholder` on inputs and textareas, and `text-align` on single-line input values. Its paint walk also takes the layer filters in `docs/copy-format.md` and can record transformed box geometry while painting. An element with `visibility: hidden` is still walked, as in browsers, so descendants that set `visibility: visible` paint and its geometry is recorded. Layout snaps to device pixels instead of whole CSS px (see [Sub-pixel layout](#sub-pixel-layout)), and text paints from its unrounded position. `filter` wraps everything its element draws, outlines and shadows included, with lengths in device pixels; `backdrop-filter` names the rounded border box it shows through and creates a stacking context (see [Filters](#filters)). |
| stylo | 0.25.0 from crates.io | CSS parsing and the cascade (Firefox's style engine) | Parses `-webkit-line-clamp`, `-webkit-box-orient`/`display:-webkit-box`, `:has()`, `@container` rules, `container-name`/`container-type`, container units and `text-wrap: balance` in Servo mode, and carries a flag for styles whose matching depends on container size queries. |
| taffy | 0.16.1 from crates.io | Block, flex and grid layout | Flex and grid containers take a size from `aspect-ratio`, as block containers already did. A block container's `line-clamp` counts the lines of nested blocks and ends its height at the clamp line. Block and flex layout apply inline-size and size containment (including the containment implied by `container-type`) when computing automatic sizes. `round_layout_to_device_pixels` rounds layout to multiples of `1 / scale` instead of whole units. |
| vello_cpu | 0.4.0 from crates.io | CPU rasterization | Glyph coverage gets Skia's luminance-dependent sRGB mask gamma and contrast correction, matching Chromium on Windows. |

Each patch has a regression test in `crates/studio/tests/renderer.rs` with a fixture in `fixtures/renderer/`. Run them with `cargo test --release`. Unoptimized layout is too slow to test.

## Sub-pixel layout

Chromium keeps layout in fractions of a pixel (1/64 of a device px) and snaps only at paint: a box's edges are rounded to device pixels from its absolute position (`PixelSnappedIntRect`), so adjacent boxes never gap or overlap, while text keeps its fractional origin and the glyph rasterizer snaps the baseline to a device row and positions x in quarter pixels. Upstream Taffy rounds every box to whole CSS px the same way, by absolute edges, but at scale 2 that is a whole *device* pixel too coarse: a box at y 24.72 painted from CSS 25 (device 50) where Chromium paints from device 49, a 0.5px border rounded away, and text moved with its rounded box.

Our fork rounds by the same edge rule in device px (`taffy::round_layout_to_device_pixels`, called with the viewport scale from `BaseDocument::resolve_layout`). After rounding, Blitz records how far it moved each content box (`content_box_subpixel_offset`, which the upstream `writing-mode` path already sets), and the painter draws text, list markers and input values from their unrounded position. Glifo then rounds hinted glyphs' y to a device row and quantizes x into quarter pixels, as Skia does. At scale 1 the boxes are unchanged; only text gains its sub-pixel x.

`fixtures/renderer/subpixel-layout.html` renders pixel-identical to Electron 45 at device scale factor 2, and `subpixel-text.html` puts glyph ink on the same rows and quarter-pixel columns. `boxes_snap_to_device_pixels` and `text_paints_from_sub_pixel_layout` in `crates/studio/tests/renderer.rs` hold both. Anchor boxes in `boxes.json` still report the unrounded layout, as `getBoundingClientRect` does (see `docs/copy-format.md`).

## Filters

`filter` and `backdrop-filter` are drawn by `crates/studio/src/effects.rs`, not by the rasterizer. The anyrender Vello CPU backend drops filter layers when multithreaded, takes one primitive, and ignores backdrop filters. So studio records the paint, rasterizes each filtered group (or what is behind a backdrop filter) on its own, runs the whole filter list on those pixels and draws the result back as an image. A paint with no filter is replayed as recorded, to the same pixels as before. This covers `blur()`, `drop-shadow()`, the color functions and blurred `text-shadow`, which shares the filter layer.

Behavior follows Chromium: filters work on sRGB values, `blur()` takes a standard deviation (large ones as three box blurs), and a backdrop filter reads what its nearest isolating ancestor has painted so far, clipped to the border box and mirrored at its edges. `fixtures/renderer/filter.html` and `backdrop-filter.html` hold Chromium's pixels. At device scale 2, Chromium's software renderer fades a large backdrop blur near the box's bottom edge; studio does not copy that.

A lifted anchor's backdrop filter (and one in a copy's anchor layer) reads the window without the lifted elements, so the layers still compose to the frame at rest. The blurred picture then travels with the element when it lifts.

## Fonts

A copy's `@font-face` fonts render the same everywhere. For the fonts it names from the system, Windows uses its own. On Linux, `crates/studio/src/fonts.rs` stands in open fonts with the same advance widths, so text breaks and boxes land alike: Liberation Sans, Serif and Mono for Arial, Times New Roman and Courier New, and Selawik for Segoe UI. `sans-serif`, `serif`, `monospace` and `system-ui` map to those whatever the machine has installed. The glyph shapes differ slightly, and `monospace` is Consolas on Windows, which has no open twin, so its text is wider on Linux. Score a copy against a Windows reference on Windows.

## Scores

`bun tools/reference/score.ts <states> <out>` renders each captured state and runs `studio twin diff`. Image regions tolerate a 2 px shift, because the remaining image error is sub-pixel placement and resampling, not wrong content. With the patches above:

| | mismatch | SSIM |
|---|---|---|
| worst state (query-partial) | 1.60% | 0.950 |
| typical card grid (rest) | 1.07% | 0.960 |
| detail views | 0.30 to 0.32% | 0.98 |

## Known gaps

- **Filters.** `filter: url()` is ignored, and so is `filter` on an inline box such as a `span`.
- **Writing mode.** `writing-mode` is still dropped. Blitz upstream has an incomplete writing-mode layout feature, but enabling it changes the whole layout coordinate pipeline and needs its own regression pass before it can be used for copies.
- **Size containment in grid layout.** Inline-size and size containment are implemented for block and flex containers. Grid needs a separate empty-items sizing pass because its tracks both size the container and position its contents; `copy check` reports size containment (explicit, or implied by `container-type`) on any box laid out by grid or another non-block, non-flex layout.
- **Text rasterization.** Light-on-dark coverage now uses Skia's mask correction. The remaining text mismatch is the finer detail of glyph positioning, hinting and antialiasing; it is still about 7% of text pixels on the card-grid states.
