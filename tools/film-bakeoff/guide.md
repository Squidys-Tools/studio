# film

A film is one JSON file. `film` reads, checks and edits it. Every command prints a few lines.

## The film

- `base`: a value for every frame state field: `camera.focalLength distance elevation azimuth roll target`, `dof.focusDistance blur`, `light.centre sigma edge peak`, `grade.exposure bloom shoulder vignette grain fade`, `window.subpixel glassSheen lift`, `twinTime`. `camera.target` and `light.centre` are `[x, y]`.
- `poses`: named bundles of fields. `extends` inherits another pose; a field a pose lacks comes from `base`.
- `shots`: in time order, each with `id`, `start`, and either `pose` (hold it) or `move: {from, to, k}` (blend two poses by `k`, 0 to 1). A shot ends where the next starts, so adding a shot shortens the one before it. A shot with neither shows `base`. `set` overrides fields for that shot. `titles` are text cards: `{text, opacity, style}`, style `headline`, `url` or `caption`.
- `modifiers`: applied after the shot to one field each, reading the shot's result as `value`.
- `params`: named numbers, `{label, value, min, max, step, unit}`. Expressions read them as `$name`.
- `cues`: sound cues `{at, track, gain, note}`. Tracks: `ticks keys ink pull swell room`. Their order in the list does not matter; each plays at its time.
- `script.actions`: what happens in the app, each `{at, do, ...}` with an optional `id`. Kinds and the keys each takes: `pointer` (to, duration), `click` (target), `type` (target, text, cps), `key` (key), `capture` (url, title), `scroll` (target, by, duration), `navigate` (hash). Typing and key presses add `keys` cues by themselves.

A value is a number, `[x, y]`, or an expression string. Expressions have `+ - * /` and parentheses, and read:

- `t` (film seconds); inside a shot `u` (0 to 1 through it), `local` (seconds into it), `duration` (its length)
- `$param`, `pose.field` (`hero.camera.distance`), `shots.<id>.start|end|duration`, any frame state field
- `script.<id>.at|end` for an action with that `id`. To refer to an action, give it an `id` first. `end` is when it finishes: `at + duration` for pointer and scroll, `at + characters / cps` for typing, and `at` itself for instant actions (click, key, capture, navigate).
- `sin cos tan abs sqrt floor ceil round min max pow clamp clamp01 lerp vec`, eases `linear inCubic outCubic inOutCubic`, `progress(x, a, b)` (0 to 1 linearly over a..b), `ramp(x, a, b)` (the same, eased), `focus(lift)`

Times in `cues` and `script` cannot read `t`, `u` or frame state. "Tied to" something means written as an expression that reads it, so it follows when that thing moves.

## Reading

```
film show <film> [path]      outline, or one part: base, poses.hero, shots.found, cues.3, script.actions.query
film timeline <film>         shots, script actions and cues with resolved times and their indexes
film look <film> <t>[,<t>...] [field-prefix...]   the frame state, e.g. look f.json 12.5,20 camera titles script
film check <film>            `ok`, or every problem with its location
film diff <a> <b>            what differs between two films
```

Paths are dotted. Shots and script actions go by `id` or index, cues by index, and a field key can be written plainly: `poses.hero.camera.distance`.
