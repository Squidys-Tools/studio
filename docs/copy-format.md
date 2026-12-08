# Copies and layers

A **copy** is a static HTML/CSS stand-in for one app's UI. The film animates it, Blitz renders it, and `studio twin diff` scores it against screenshots of the real app.

## A copy

- One `index.html` with inline or local CSS, local images and local fonts. No scripts, because nothing runs them.
- **States** are classes or attributes on elements. Hover, focus, open and similar are written as plain classes such as `.is-hover`, never as `:hover`, so a film can set them on any frame.
- **Motion** comes from CSS custom properties that the film sets each frame, for example `--t`, `--scroll` or `--caret`. Transitions and `@keyframes` are inert.
- **`data-anchor="name"`** marks an element the film can address: move it, focus the lens on it, point at it, or lift it into its own layer. Names are stable across states.

The renderer has no copy rules beyond these. CSS it gets wrong is fixed in our Blitz fork (see `docs/renderer.md`), and `studio copy check` reports any CSS the renderer drops.

## A render

`render(copy, state, vars, viewport, scale)` returns these, all at `viewport × scale` device px:

| Output | Content |
|---|---|
| `color` | The full frame, as Chromium would paint it. |
| `base` | The frame without any anchored subtree, as premultiplied RGBA. |
| `anchor/<name>` | Only that anchor's subtree, as premultiplied RGBA, transparent elsewhere. Its ancestors' transforms, clips and opacity still apply. |
| `id` | A u16 per pixel: the topmost anchor painted there, with 0 meaning base. |
| `text` | An 8-bit coverage mask of glyphs only, for the lens and grade passes. |
| `boxes.json` | Each anchor's border box and clip, in device px, plus the image and text regions used by `twin diff`. |

Compositing `base`, then every `anchor/*` in paint order, gives back `color`. The exception is an anchor that a later non-anchored sibling paints over; `studio copy check` warns about that case.

## CLI

`studio copy <in.html> <out-dir> <width> <height> <scale>` renders one static copy and writes:

- `color.png` and `base.png`
- `anchor/<name>.png` for every `data-anchor`, in paint order in `boxes.json`
- `id.png`, a 16-bit grayscale PNG (big-endian samples, as PNG stores them)
- `text.png`, an 8-bit grayscale PNG
- `boxes.json`, with `anchors` (`id`, `borderBox`, `clip`) and the `regions` array accepted by `studio twin diff --regions`

The color-type PNGs are the renderer's premultiplied RGBA bytes. In particular, anchor pixels outside the subtree are zero, and an ancestor's opacity multiplies both color and alpha inside it.

`studio copy <in.html> <out-dir> <width> <height> <scale> --film <film.json> --at <t>` writes the same outputs with the film script applied at that time. The film's anchors come from the copy itself, so `@name` in the film and the rendered `boxes.json` agree.

## What a film sets

Copies have no scripts. `CopyPlayer` (in `crates/studio/src/play.rs`) keeps one parsed copy, declares the film state in its DOM, resolves style and layout incrementally, and repaints it. It caches by the copy state actually applied: camera-only film motion and pointer motion inside the same hit chain reuse the previous paint, while copy time, fired-action, typing, scroll, route and hover/press-chain changes do not.

Per frame the player sets:

- **Time:** `--t` on the root element is the frame's `twinTime` in seconds. For every fired action with `id="save"`, `--since-save` is the seconds since it fired. Copy CSS can use these in `calc()` or `clamp()`. The player sets only the time vars the copy reads with `var()` (in its HTML or local stylesheets), so a copy that never reads `--t` is not repainted just because time passed.
- **Actions:** every fired action with `id="save"` puts `did-save` on the root element, so `.did-save .toast` can appear. `key` and `capture` have no other built-in meaning. The latest `navigate` puts its hash in `data-route` on the root.
- **Pointer:** the macOS arrow is composited over the cached copy raster as a sprite, with subpixel positioning and its hotspot at the arrow tip, so its motion never repaints the copy. The element hit under the pointer and its ancestors get `.is-hover`; during the 120 ms press after a click, the chain hit at the click target gets `.is-active`.
- **Typing:** an `input` or `textarea` target receives the typed prefix as its value. Any other element receives it as text content. The target gets `.is-focused` and `--caret`, the number of characters typed.
- **Scroll:** a scroll target's real Blitz scroll offset is set, rather than a transform, so overflow clipping, sticky positioning and scrollbars see browser-like state.

Targets may be `@anchor` names or CSS selectors. Anchor names resolve against the copy's live `data-anchor` elements and selector targets through Blitz's selector engine.

An anchor element can declare copy-owned motion with `data-sprite-sheet`, `data-sprite-cols`, `data-sprite-rows` and `data-sprite-fps`. Playback hides the element in the DOM paint and composites the sheet frame for `twinTime` over its anchor box. The frame index is clamped at the end of the sheet, so a finite wake animation can come to rest without further raster uploads. A `data-sprite-map` attribute may hold one comma-separated sheet-cell index per timeline frame; playback resolves the timeline index through it before clamping, so identical raster frames can be deduplicated without changing their timing.

### Validation

`studio copy check <in.html> [width height scale] [--json]` validates a copy without writing layers. Width, height and scale default to `1440 900 1`.

Stdout is one compact line per distinct finding (`×N` marks repeated identical findings), then one summary line:

```text
error <style>:40:3 .card { writing-mode: vertical-rl } dropped: unsupported property
warn anchor "search" painted over by div.overlay (1240 px)
note <style>:55:3 .scroller { scroll-padding-block: 28px } dropped: unsupported property
copy check: 1 error, 1 warning, 1 note
```

Errors are declarations, selectors or rules Stylo drops when they can change pixels in the static frame, plus a small explicit list of parsed properties Blitz is known to ignore. Notes are dropped declarations an explicit per-property table proves cannot change a static frame: interaction-only CSS such as `app-region`, scroll-positioning CSS such as `scroll-padding-block`, time-only transition/animation CSS, and context-proved cases such as `content-visibility: visible`. Unlisted or unproven properties stay errors; for example `scrollbar-gutter: stable` reserves layout space, and `will-change: transform` can change stacking. Warnings are anchors whose pixels are covered by a later-painted non-anchored element, breaking reconstruction from `base` plus anchor layers.

For `<style>` elements, locations use `<style>:line:column` where `line` is the line in the HTML file (not the stylesheet-relative line). The column is also in the HTML line for a declaration on the first line of stylesheet content; later lines keep their stylesheet column. Inline `style` attributes keep `style="":line:column`, external sheets keep their URL, and renderer-computed findings have no line. Identical findings are collapsed even when repeated identical `<style>` sheets put them at different HTML lines; the count is `×N` and the reported location is the first one.

`--json` prints one object with `errors`, `warnings`, `notes` and `summary`; each collapsed finding keeps its count and first location. Exit status is 1 when there are errors, 0 when there are only warnings, only notes, or no findings.

## How layers are painted

Blitz's painter (`blitz-paint/src/render.rs`) walks the tree once, from `render_element` to `draw_children`, carrying transforms, clips and opacity. A layer is the same walk with a filter:

- **`All`:** today's behaviour.
- **`Except(anchors)`:** the walk skips an anchored element and its subtree.
- **`Only(anchor)`:** the walk descends through ancestors, applying their transforms, clips and opacity, without painting their own backgrounds, borders or content. It paints the anchor's subtree in full and culls everything else.
- **`TextOnly`:** paints glyph runs and nothing else.

Layout and style resolve once per frame and every layer reuses them. A frame costs one layout plus one paint per requested layer.

## The inkling copy

`copies/inkling/index.html` is the trailer copy of inkling's library. It was merged from frozen captures of the real preview build (`tools/reference/capture.cjs`), not recreated by hand: the pasted-card capture supplies the shell, sidebar, toast and pasted grid; the rest capture supplies the resting grid; the ordered trailer captures supply the searching and results grids; the search-focus capture supplies the expanded field. Assets are content-addressed and downscaled to what the 1440×900 scale-2 twin needs.

Film hooks switch the fragments. `did-capture` swaps the rest grid for the pasted grid, bumps the library count and shows the toast; `did-search-click` swaps the resting pill for the expanded field; `did-query` swaps the pasted grid for the ordered searching grid, whose composer tile is gone and whose masonry lanes have reflowed; `data-route="results"` swaps in the results grid. The hero card, landed card, search pill and field, mascot, search eyes, results grid and toast are anchors. Hover comes from the pointer's hit chain. The mascot and search eyes are full-timeline sprite sheets drawn by inkling's own `MascotPlayer`, `BotEngine` and canvas painters. `data-sprite-map` deduplicates their identical frames: the sidebar canvas is not live, so the real shared player sleeps after its opening wake; the search eyes are live, and becoming visible after the search click wakes the same clock again. The eyes are blank in the first capture after the click, then follow the player; their entrance fade and, once the query is nonempty, their CSS bob are baked into the eye frames.

The results navigate has `id="results"`, so `--since-results` drives the entrance declaratively. Inkling's measured entrance is opacity plus an 8px rise over 240ms with ease-out cubic (`1 - (1-p)³`); the per-card delay is distance from the grid's top-left times 200ms and capped at 160ms (20, 68, 118 and 160ms across the first row, 110 and 160ms for the lower cards). The capture toast uses `--since-capture`: it stays for 5s, then fades while sliding right by one width plus 24px over 200ms with the same curve. CSS `pow()` and `clamp()` evaluate those curves from the film-time variables because transitions and keyframes are inert in copies.

Render the trailer:

```sh
studio render fixtures/film/inkling.film.json .scratch/inkling-trailer.mp4 --twin copies/inkling/index.html
```

Check it against the real app with the frames inkling's studio captured while playing the same film (`.artifacts/studio/inkling/twin/proxy/NNNNN.webp` in inkling, 1440×900, frame *n* at *n*/24 s). Render the copy alone at one time or as a sequence, then diff and sheet:

```sh
studio copy copies/inkling/index.html .scratch/copy 1440 900 1 --film fixtures/film/inkling.film.json --at 17.2
studio copy copies/inkling/index.html .scratch/copy-frames 1440 900 1 --film fixtures/film/inkling.film.json --frames 617 --fps 24
studio twin diff <real.png> <copy.png> <heat.png>
```


### Regenerating the inkling mascot sprites

The generator imports inkling read-only and runs its real mascot code in inkling's Electron/Chromium. It reproduces the twin capture's rAF clock: the seeded library's processing job puts the shared player in `notify`/`neutre` before time zero, the non-live sidebar canvas sleeps after the player's four-second wake, and the live eyes canvas rearms that clock after the search click. It writes scale-2 sheets, first-frame fallbacks and `report.json` with the frame-index maps:

```sh
bun tools/reference/mascot-frames.ts --inkling <inkling-checkout> --out .scratch/mascot-frames
```

Copy `mascot-atlas.png` and `search-eyes-atlas.png` into `copies/inkling/assets/` (the committed names are `mascot-notify-atlas.png` and `search-eyes-atlas.png`) and copy the two `map` arrays from `report.json` into the elements' `data-sprite-map` attributes. The output is deterministic for the same inkling checkout, Chromium version, film click time and 24 fps timeline.

### Re-running the ordered capture

Serve inkling's preview build read-only (for example `python -m http.server <port> --bind 127.0.0.1 --directory <inkling>/dist/web`), write captures under `.scratch/`, and run inkling's Electron on `tools/reference/capture.cjs` with a job like:

```json
{"mode":"capture","states":"tools/reference/inkling.trailer.states.cjs","url":"http://127.0.0.1:<port>/index.html","out":".scratch/inkling-trailer-capture"}
```

`inkling.trailer.states.cjs` reproduces the trailer order in each page: paste `https://tides.example/harbor`, open the search pill, type `in t`, finish `in the rain`, and wait for results. The two typing states clear the page's pending timers so the 220ms search debounce never replaces the library grid. `trailer-results-arrival` uses `stopMotion(true)`, which pauses animation-time effects and bakes their current opacity and transform into the frozen HTML; settled states use the ordinary `stopMotion()` finish behavior. Never point the capture at a real user library.
