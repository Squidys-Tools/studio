# Films

The film core (`crates/film`) turns a film file into the frame state at any time. It is pure: the same film, params, anchors and time always give the same state. Agents and the UI read and edit films through `studio film` (or the `film` binary): reads, `check`, and JSON ops through `apply`, each write checked before it lands. `docs/film-cli.md` is its guide, which `film help` prints. This page describes the data underneath.

## A film

A film is JSON. Every value is a number, an expression string, or `[x, y]`. Keys into the frame state are flat dotted paths such as `camera.distance` or `light.centre`; `camera.target` and `light.centre` are vectors.

| Key | What it holds |
|---|---|
| `duration`, `params` | Length in seconds; named numbers with a range, overridable per render. |
| `defs` | Named expressions any other expression can read. |
| `base` | A value for every frame state field. A shot changes only what it names. |
| `modifiers` | Applied after the shot to one field each, reading the shot's result as `value`, e.g. a slow drift `value - 4 * t`. |
| `poses` | Named bundles of fields. `extends` inherits another pose; a missing field falls back to `base`. |
| `shots` | `id`, `start`, then a `pose` or a `move` (`from`, `to`, `k`), plus `set`, `defs`, `titles`, `lifts` and `rain`. A shot ends where the next starts. |
| `cues` | Sound cues on film time. Typing and key presses in `script` add `keys` cues themselves. |
| `script` | What happens in the copy: `pointer`, `click`, `type`, `key`, `capture`, `scroll`, `navigate`, each at a time. |

A `move` lerps every field either pose sets by `k`, so one ease drives camera, light and blur together. `set` overrides any field for the shot.

A shot's `lifts` raise elements of the copy off the window: `{ "anchor": "hero-card", "height": "rise" }` floats the element with `data-anchor="hero-card"` that many pt above it, with its own shadow and focus. `height` is an expression like any other. An element can be raised only where the twin is a copy, not a still picture, and at most 8 at once. A raised element is drawn over everything on the window, including what the app draws over it there.

A shot's `rain` is how hard it rains over the window, from 0 to 1, as an expression: `"rain": "ramp(t, 14.9, 15.5)"`. Drops fall behind and in front of raised elements and splash on them and on the window. Bloodshot works out where the drops are and studio draws them, so a film with rain needs a Bloodshot checkout: `bloodshot.md`.


## Script state

`script_at(film, t, params, anchors)` is declarative: it returns everything the copy shows at `t`, independent of how playback reached that time. Pointer moves chain from the position the previous move had reached, eased with `inOutCubic`; typing starts with its first character at the action's `at` and adds characters at `cps`; scroll offsets accumulate per target.

The state also carries discrete-action data for the copy player: `fired_actions` maps every fired action `id` to its resolved start time (continuous actions count from their start), `clicks` carries each fired click target and time for the 120 ms press window, and `route` is the latest `navigate` hash. How these become classes, variables and attributes on a copy is specified in `docs/copy-format.md`.

## Expressions

`+ - * /`, parentheses, and:

- **Time:** `t` (film seconds), and inside a shot `u` (0 to 1 through it), `local` (seconds into it) and `duration`.
- **Names:** `$param`, a def, `pose.field` (for example `blot.camera.distance`), `shots.<id>.start|end|duration`, `script.<id>.at|end` for an action with an `id`, and any frame state field, read after this frame's shot and modifiers.
- **Anchors:** `@name` is the centre of a copy's `data-anchor` element in twin CSS px, from the `boxes.json` that `studio copy` writes; `@name.left`, `.top`, `.right`, `.bottom`, `.width`, `.height`, `.x` and `.y` read one number.
- **Functions:** `sin cos tan abs sqrt floor ceil round min max pow clamp clamp01 lerp vec`, the eases `linear inCubic outCubic inOutCubic`, `progress(x, a, b)` (linear 0 to 1 over `a..b`), `ramp(x, a, b)` (the same, eased in and out), and `focus(lift)`, the lens-to-target distance for this frame's camera.

Times in `cues` and `script` are fixed, so `t`, `u` and frame state are not available there.

## Checking

`check` reports every problem as one line, `location: message`, located at the key as written and with a suggestion for a misspelt name. It checks structure, then evaluates every frame, the cues and the script, so a cycle, an unknown name or a bad call fails before a render. Without a copy loaded, anchors read as empty boxes and are not checked.

`fixtures/film/inkling.film.json` is inkling's trailer ported to this format. `tools/reference/film-golden.ts` samples the original closure-based film, and `crates/film/tests/inkling.rs` holds the port to it within 1e-9, with default and overridden params, including the cue list.
