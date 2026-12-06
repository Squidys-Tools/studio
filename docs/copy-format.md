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

The color-type PNGs are the renderer's premultiplied RGBA bytes. In particular, anchor pixels outside the subtree are zero, and an ancestor's opacity multiplies both color and alpha inside it. The CLI does not yet apply states or vars; those belong to the film core that calls this renderer.

## How layers are painted

Blitz's painter (`blitz-paint/src/render.rs`) walks the tree once, from `render_element` to `draw_children`, carrying transforms, clips and opacity. A layer is the same walk with a filter:

- **`All`:** today's behaviour.
- **`Except(anchors)`:** the walk skips an anchored element and its subtree.
- **`Only(anchor)`:** the walk descends through ancestors, applying their transforms, clips and opacity, without painting their own backgrounds, borders or content. It paints the anchor's subtree in full and culls everything else.
- **`TextOnly`:** paints glyph runs and nothing else.

Layout and style resolve once per frame and every layer reuses them. A frame costs one layout plus one paint per requested layer.
