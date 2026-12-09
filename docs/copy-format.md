# Copies and layers

A **copy** is a static HTML/CSS stand-in for one app's UI. The film animates it, Blitz renders it, and `studio twin diff` scores it against screenshots of the real app.

## A copy

- One `index.html` with inline or local CSS, local images and local fonts. No scripts, because nothing runs them.
- **States** are classes or attributes on elements. Hover, focus, open and similar are written as plain classes such as `.is-hover`, never as `:hover`, so a film can set them on any frame.
- **Motion** comes from CSS custom properties that the film sets each frame, for example `--t`, `--scroll` or `--caret`. Transitions and `@keyframes` are inert. Motion a stylesheet cannot express (canvas, WebGL, JS-driven or long-running animation) is recorded from the real app as an animated element; see [Animated elements](#animated-elements).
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
| `boxes.json` | Each anchor's border box (from its sub-pixel layout, as the app's `getBoundingClientRect` has it, not the device-pixel snapped box it paints from) and the clip its ancestors apply to it, in device px, plus the image and text regions used by `twin diff`. |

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

### Frame sequences

`studio copy <in.html> <out-dir> <width> <height> <scale> --film <film.json> --frames <n> --fps <fps> [--crop x,y,w,h] [--unique]` plays the film on the copy and writes frame *i* (at *i*/fps s) as `NNNNN.png`, the composited color frame with sprites and pointer. It prints one JSON line of stats: `frames`, `totalMs`, `paints` (rasterized repaints), `reused` (repaints whose recorded paint matched the last one, so its raster was reused), `unique`, the output size `outWidth`×`outHeight` in device px, and per-phase wall times (`playMs`, `pixelsMs`, and `encodeMs`/`writeMs` summed over the encoder threads).

Frames with the same pixels are encoded once. Every frame still gets its own `NNNNN.png`: a repeat is a hard link to the first file with those pixels (a copy where the file system has no hard links), so a repeat costs no encode and no data written. Treat the files as read-only, since editing one edits every frame linked to it. A rerun into the same directory deletes each file before writing it, so it never writes through an old link. With `--unique`, only the first frame of each distinct raster is written and repeats get no file; `manifest.json` names the file to read.

`manifest.json` is deleted when a run starts and written last, once every file exists, so a run that fails leaves no manifest:

```json
{
  "count": 617,
  "unique": 375,
  "fps": 24,
  "width": 2880,
  "height": 1800,
  "crop": null,
  "links": true,
  "frames": ["00000.png", "00001.png", "00001.png", ...]
}
```

`frames[i]` is the file of the first frame with frame *i*'s pixels. Frames that name the same file are identical, so a scorer can score each distinct file once. `width` and `height` are the output files' size in device px. `links` is false under `--unique`.

`--crop x,y,w,h` writes only that region, given in CSS px like `width` and `height`. It is scaled to device px, rounded outward to whole pixels and clamped to the frame; `crop` in the manifest records the result as device px `[x, y, width, height]`. Dedupe compares the cropped pixels, so frames that differ only outside the region share a file. For example, `--crop 8,10,40,40` is the inkling copy's `ink-blot` mascot box, 80×80 device px at scale 2. A crop still plays and paints the whole copy; it saves encoding, disk and scoring.

Sequence PNGs use the `png` crate's `Fast` compression (fdeflate with adaptive filtering). It encodes about 18 times faster than the default zlib level 6, for files about 6% larger. The pixels are the same. Encoding runs on up to four worker threads while the next frame plays, with at most two queued frames per worker.

## What a film sets

Copies have no scripts. `CopyPlayer` (in `crates/studio/src/play.rs`) keeps one parsed copy, declares the film state in its DOM, resolves style and layout incrementally, and repaints it. It caches by the copy state actually applied: camera-only film motion and pointer motion inside the same hit chain reuse the previous paint, while copy time, fired-action, typing, scroll, route and hover/press-chain changes do not.

Per frame the player sets:

- **Time:** `--t` on the root element is the frame's `twinTime` in seconds. For every fired action with `id="save"`, `--since-save` is the seconds since it fired. Copy CSS can use these in `calc()` or `clamp()`. The player sets only the time vars the copy reads with `var()` (in its HTML or local stylesheets), so a copy that never reads `--t` is not repainted just because time passed.
- **Actions:** every fired action with `id="save"` puts `did-save` on the root element, so `.did-save .toast` can appear. `key` and `capture` have no other built-in meaning. The latest `navigate` puts its hash in `data-route` on the root.
- **Pointer:** the macOS arrow is composited over the cached copy raster as a sprite, with subpixel positioning and the sprite origin at the pointer position (the visible tip is 4.5,1.5 inside it), so its motion never repaints the copy. A film shows the arrow once it has a pointer: from the first frame when `script.pointer` gives a start (inkling's twin starts it at the viewport centre), otherwise from the first pointer move. That parked start is visual only, matching reference input replay: hover hit-testing begins with the first nonzero pointer movement and then persists. The element hit under the pointer and its ancestors get `.is-hover`; during the 120 ms press after a click, the chain hit at the click target gets `.is-active`.
- **Typing:** an `input` or `textarea` target receives the typed prefix as its value. Any other element receives it as text content. The target gets `.is-focused` and `--caret`, the number of characters typed.
- **Scroll:** a scroll target's real Blitz scroll offset is set, rather than a transform, so overflow clipping, sticky positioning and scrollbars see browser-like state.

Targets may be `@anchor` names or CSS selectors. Anchor names resolve against the copy's live `data-anchor` elements and selector targets through Blitz's selector engine.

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

## Animated elements

An animated element is an anchor whose pixels come from a sprite sheet recorded from the real app instead of from the DOM. It suits anything copy CSS cannot reproduce: canvas drawing, WebGL, JS-driven motion, or keyframes whose timing depends on app state. The element stays in the copy as a stand-in with the right size and place; playback hides its own paint and draws the sheet over it.

```html
<img data-anchor="search-eyes" src="assets/eyes-rest.png" style="width:22px;height:22.5625px"
  data-sprite-sheet="assets/motion/search-eyes.png" data-sprite-cols="12" data-sprite-rows="22"
  data-sprite-fps="24" data-sprite-map="0*354,1-11,12*2,13-256" data-sprite-bounds="0 -1.5 49 24.5">
```

| Attribute | Meaning |
|---|---|
| `data-sprite-sheet` | PNG of equal cells, left to right then top to bottom, relative to the copy. Cells are in device px. |
| `data-sprite-cols`, `data-sprite-rows` | The grid. The image must divide evenly. |
| `data-sprite-fps` | Timeline rate, default 24. Timeline frame *n* covers twin time [*n*/fps, (*n*+1)/fps). |
| `data-sprite-map` | Sheet cell per timeline frame, comma-separated. `c*n` repeats cell *c* *n* times; `a-b` counts from *a* to *b*, in either direction. Without a map, timeline frame *n* is cell *n*. |
| `data-sprite-bounds` | The cell's box as `x y width height`, in CSS px relative to the anchor's border box, for motion that leaves the box (an entrance offset, a bob, a glow). Without it, a cell covers the border box. |

Playback rules:

- **Timeline.** The cell is `map[floor(twinTime × fps)]` on the film's twin clock from 0, not from when the element appears. Past the end of the map the last cell holds, so a finished animation comes to rest. A sheet that must keep moving has to cover the film's whole twin timeline; for the inkling copy, `inkling_sprite_sheets_cover_the_whole_trailer` in `crates/studio/tests/play.rs` guards this.
- **Visibility.** The sheet plays only while the copy shows the anchor: neither it nor an ancestor is `display: none` or `opacity: 0`, and its parent is `visibility: visible`. A shown sheet is not faded by copy-side opacity. Fades, offsets and transforms of the element and its ancestors in the real app are recorded into the cells, relative to the element's resting box.
- **Anchor.** Playback sets `visibility: hidden` on the anchor, so it keeps its layout and its box (ancestor transforms included) but paints nothing of its own. Children that set `visibility: visible` still paint. Do not animate the anchor or its ancestors in copy CSS for motion the sheet already records, or it moves twice.
- **Placement.** The anchor's border box keeps its sub-pixel layout. Blitz, like Chromium, paints boxes from layout snapped to device pixels (see `docs/renderer.md`), but the recorder measured the element in the app at its fractional position, and its cells already hold the app's own snapping. inkling's search eyes are laid out at y 24.72: their box paints from device y 49 at scale 2, and the sheet is placed at 49.44.
- **Compositing.** The cell is composited over the cached copy raster, the same way as the pointer, inside the clip the anchor's ancestors apply (not the anchor's own overflow clip, so an image's sheet may leave its box). A sheet never dirties the DOM paint. Frames whose cells and visibility do not change return the same raster, so the stage uploads nothing new. A new cell costs one composite, not a layout or paint.

`animated_elements_play_their_map_only_while_shown` in `crates/studio/tests/play.rs` covers these rules on `fixtures/copies/animated.html` and `fixtures/film/animated.film.json`.

### Recording

`tools/reference/record-motion.ts` makes the sheets from the real app:

```sh
bun tools/reference/record-motion.ts --config tools/reference/inkling.motion.cjs \
  --film fixtures/film/inkling.film.json --app <inkling>/dist/web --copy copies/inkling/index.html \
  --electron <inkling>/node_modules/electron/dist/electron.exe
```

1. It resolves the film with `film dump` and loads the app build (served read-only) or URL in an offscreen Electron window.
2. A virtual clock is installed before any app code, as in inkling's twin capture. `requestAnimationFrame` runs on a 60 Hz grid, timers and `Date`/`performance` follow virtual time, and Web Animations are pinned to the virtual time they are first seen.
3. Once the `ready` selector matches, the app gets `bootMs` of real time for asynchronous startup. The clock then warms for `warmMs` before film time 0.
4. For each 24 fps frame it plays the film's script actions that are due: pointer moves with hover, clicks, keys, typing, paste captures, scroll and navigation. Discrete actions fire at the previous frame's time, as in the twin. It then advances the clock and samples each element:
   - its visibility, box, opacity and resting box (with every running animation on it and its ancestors moved to its end);
   - its pixels: `canvas` mode reads the canvas, and `region` mode captures the page over the resting box plus `pad`.
5. Identical cells are shared. It writes `<copy dir>/assets/motion/<name>.png` and rewrites that anchor's `data-sprite-*` attributes. Logs, the job and `motion.json` go to `.scratch/motion/`.

For another app, write a config module like `tools/reference/inkling.motion.cjs`:

- `viewport` (`width`, `height`, `scale`); `start` (URL hash); `ready` (a selector for the first real content); `bootMs`; `warmMs`.
- `targets`: app selectors for the film's `@anchor` targets.
- `skip`: ids of film actions that only drive the copy.
- `elements`: `{ name, selector, mode: "canvas" | "region", pad? }`, where `name` is the copy's `data-anchor`.

The copy element must already exist with that anchor; the recorder only patches its attributes.

### Full-page reference capture

The same recorder can film the whole page instead of sprite regions, for a lossless reference sequence:

```sh
bun tools/reference/record-motion.ts --mode full-page --config tools/reference/inkling.motion.cjs \
  --film fixtures/film/inkling.film.json --app <inkling>/dist/web \
  --out <scratch>/ref-2x --electron <inkling>/node_modules/electron/dist/electron.exe --frames 617
```

The clock, boot and warm-up, director, viewport and scale come from the same config as sprite recording. It writes `NNNNN.png` at `viewport × scale` device px, frame *n* at *n*/fps, plus `manifest.json` with the source, dimensions, scale, fps, frame count, per-frame times, each frame's RGBA SHA-256, and the recorder commit. Full-page frames also draw the pointer arrow inkling's twin draws (a 22×32 macOS arrow with its tip 4.5, 1.5 px into the box), since the capture shows no system cursor; sprite recording leaves it out. Because the output is a ground-truth capture, write it outside the repository and do not commit it.

### Sequence scores

`studio twin score <reference-dir> <copy-frames-dir> [--crop name=x,y,w,h ...] [--scale n]` compares two PNG frame sequences as mean absolute RGB error in 0–255 units. It scores the whole frame and each crop: the mean over aligned frames, the worst frame, the number of frames over 10, the five worst frames, and the best timing offset in -3..+3. Offset +1 means reference frame *i* is compared with candidate frame *i+1*. Stdout is one JSON object; stderr is the short human summary.

Crop values are CSS px at scale 1 as `x,y,width,height` and are multiplied by the reference scale. `--scale` overrides the scale; otherwise the scorer reads `scale` from the reference directory's `manifest.json`, defaulting to 1. The built-in crops are `blot` at x 8, y 10, width 40, height 40 (the box ending at 48,50) and `eyes` at x 504, y 24, width 24, height 24 (the box ending at 528,48). Additional `--crop` values add to those, or replace one with the same name.

### Native CSS animation

Blitz carries Stylo's animation engine, and `document.resolve(t)` takes an animation clock, so copies could in principle play their own `@keyframes` and transitions. Studio does not, for these reasons:

- Stylo starts an animation at the first style resolve after the change that triggers it, and keeps that start as state. Playback would then depend on the order frames were rendered, and `studio copy --at` (random access) would disagree with a sequential render.
- Every running animation would force a layout and paint on every frame, which the copy cache exists to avoid.
- Copies captured from a live app freeze or strip their running animations anyway.
- Blitz does not implement SMIL.

Film-time custom properties (`--t`, `--since-<id>`) cover CSS motion with explicit timing, and sprite sheets cover the rest.

## How layers are painted

Blitz's painter (`blitz-paint/src/render.rs`) walks the tree once, from `render_element` to `draw_children`, carrying transforms, clips and opacity. A layer is the same walk with a filter:

- **`All`:** today's behaviour.
- **`Except(anchors)`:** the walk skips an anchored element and its subtree.
- **`Only(anchor)`:** the walk descends through ancestors, applying their transforms, clips and opacity, without painting their own backgrounds, borders or content. It paints the anchor's subtree in full and culls everything else.
- **`TextOnly`:** paints glyph runs and nothing else.

Layout and style resolve once per frame and every layer reuses them. A frame costs one layout plus one paint per requested layer.

## The inkling copy

`copies/inkling/index.html` is the trailer copy of inkling's library. It was merged from frozen captures of the real preview build (`tools/reference/capture.cjs`), not recreated by hand: the pasted-card capture supplies the shell, sidebar, toast and pasted grid; the rest capture supplies the resting grid; the ordered trailer captures supply the searching and results grids; the search-focus capture supplies the expanded field. Assets are content-addressed and downscaled to what the 1440×900 scale-2 twin needs.

Film hooks switch the fragments. `did-capture` swaps the rest grid for the pasted grid, bumps the library count and shows the toast; `did-search-click` swaps the resting pill for the expanded field; `did-query` swaps the pasted grid for the ordered searching grid, whose composer tile is gone and whose masonry lanes have reflowed; `data-route="results"` swaps in the results grid. The hero card, landed card, search pill and field, mascot, search eyes, results grid and toast are anchors. Hover comes from the pointer's hit chain.

The sidebar mascot (`ink-blot`) and the search eyes (`search-eyes`) are animated elements, recorded from the preview build with `tools/reference/inkling.motion.cjs`. The sidebar canvas is not live, so the real shared mascot player sleeps after its opening wake, and its map holds one cell for most of the film. The eyes are live: showing them after the search click wakes the same clock again. Their cells include their entrance (28px from the right at scale 0.9, fading in after 60ms) and, once the query is nonempty, their 1.5px bob. That is why their bounds are wider and taller than the 22px canvas.

Opening the search field follows the app:

- Only the glass backing flies from the resting pill's box to the field's, over 300ms on `cubic-bezier(0.2, 0, 0, 1)`.
- The query fades in 16px from the right after 90ms, and the hint 16px from the left after 130ms.

The copy evaluates the bezier from `--since-search-click` with two Newton steps in `calc()`. The twin fires the click at the previous 24 fps frame, so the copy starts the flight 1/30 s before the film's 14.7 s click.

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


### Re-recording the mascot and eyes

Build inkling's preview (`dist/web`) in the read-only checkout. Then run the recorder command under [Recording](#recording), which uses inkling's own Electron and Chromium. It rewrites `copies/inkling/assets/motion/` and the two anchors' attributes. The output is deterministic for the same build, Chromium version and film.

### Re-running the ordered capture

Serve inkling's preview build read-only (for example `python -m http.server <port> --bind 127.0.0.1 --directory <inkling>/dist/web`), write captures under `.scratch/`, and run inkling's Electron on `tools/reference/capture.cjs` with a job like:

```json
{"mode":"capture","states":"tools/reference/inkling.trailer.states.cjs","url":"http://127.0.0.1:<port>/index.html","out":".scratch/inkling-trailer-capture"}
```

`inkling.trailer.states.cjs` reproduces the trailer order in each page: paste `https://tides.example/harbor`, open the search pill, type `in t`, finish `in the rain`, and wait for results. The two typing states clear the page's pending timers so the 220ms search debounce never replaces the library grid. `trailer-results-arrival` uses `stopMotion(true)`, which pauses animation-time effects and bakes their current opacity and transform into the frozen HTML; settled states use the ordinary `stopMotion()` finish behavior. Never point the capture at a real user library.
