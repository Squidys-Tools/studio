# film

A film is one JSON file. `film` reads, checks and edits it. Every command prints a few lines. `film help` prints this guide.

## The film

Its top-level parts are `id`, `title`, `duration` (seconds), `base`, `params`, `defs`, `poses`, `shots`, `modifiers`, `cues` and `script`. A film may lack any of them but `id`, `duration`, `base` and `shots`; `film show <film>` lists the ones it has.

- `base`: a value for every frame state field: `camera.focalLength distance elevation azimuth roll target`, `dof.focusDistance blur`, `light.centre sigma edge peak`, `grade.exposure bloom shoulder vignette grain fade`, `window.subpixel glassSheen lift`, `twinTime`. `camera.target` and `light.centre` are `[x, y]`.
- `poses`: named bundles of fields. `extends` inherits another pose; a field a pose lacks comes from `base`.
- `shots`: in time order, each with `id`, `start`, and either `pose` (hold it) or `move: {from, to, k}` (blend two poses by `k`, 0 to 1). A shot ends where the next starts, so adding a shot shortens the one before it. A shot with neither shows `base`. `set` overrides fields for that shot. `titles` are text cards: `{text, opacity, style}`, style `headline`, `url` or `caption`. A title shows only during its shot, and its `opacity` can read the shot's `u`, `local` and `duration`.
- `modifiers`: applied after the shot to one field each, reading the shot's result as `value`.
- `params`: named numbers, `{label, value, min, max, step, unit}`. Expressions read them as `$name`.
- `cues`: sound cues `{at, track, gain, note}`. Tracks: `ticks keys ink pull swell room`. Their order in the list does not matter; each plays at its time.
- `script.actions`: what happens in the app, each `{at, do, ...}` with an optional `id`. Kinds and the keys each takes: `pointer` (to, duration), `click` (target), `type` (target, text, cps), `key` (key), `capture` (url, title), `scroll` (target, by, duration), `navigate` (hash). Typing and key presses add `keys` cues by themselves. Their order in the list does not matter either.

A value is a number, `[x, y]`, or an expression string. Expressions have `+ - * /` and parentheses, and read:

- `t` (film seconds); inside a shot `u` (0 to 1 through it), `local` (seconds into it), `duration` (its length)
- `$param`, `pose.field` (`hero.camera.distance`, `hero.camera.target`), `shots.<id>.start|end|duration`, any frame state field. A pose field can read another field of its own pose by the pose's name: in pose `close`, `"light.centre": "close.camera.target"`. A bare field name reads the current frame, which mid-move is a blend.
- `script.<id>.at|end` for an action with that `id`. To refer to an action, give it an `id` first. `end` is when it finishes: `at + duration` for pointer and scroll, `at + characters / cps` for typing, and `at` itself for instant actions (click, key, capture, navigate).
- `sin cos tan abs sqrt floor ceil round min max pow clamp clamp01 lerp vec`, eases `linear inCubic outCubic inOutCubic`, `progress(x, a, b)` (0 to 1 linearly over a..b), `ramp(x, a, b)` (the same, eased), `focus(lift)`

Times in `cues` and `script` cannot read `t`, `u` or frame state. "Tied to" something means written as an expression that reads it, so it follows when that thing moves.

## Reading

```
film show <film> [path...]   outline, or parts: base, poses.hero, shots.found, cues.3, script.actions.query
film timeline <film>         shots, script actions and cues with resolved times and their indexes
film look <film> <t>[,<t>...] [field-prefix...]   the frame state, e.g. look f.json 12.5,20 camera titles script
film check <film>            `ok`, or every problem with its location
film diff <a> <b>            what differs between two films
```

Paths are dotted. Shots and script actions go by `id` or index, cues by index, and a field key can be written plainly: `poses.hero.camera.distance`. Field keys are flat (`"dof.blur"`), so `show <film> base.dof` lists every `dof.*` key in `base`. A path that names nothing says what is there instead.

Cues and script actions can also be picked by what they are, which is safer than an index because indexes move when items are added or removed:

- `cues[track=ticks,gain=0.9]`: keys `at`, `track`, `gain`, `note`
- `script.actions[do=pointer,at=22.4]`: keys `at`, `end`, `do`, `id`, `to`, `target`, `text`, `key` and the other action keys

`at` and `end` compare resolved times, and `at=15..18` is a range; other keys compare the value as written (`to=[304,363]`). `show` prints each match with its index.

## Editing

```
film apply <film> <ops> [--dry] [--force]
```

`<ops>` is one JSON op or a JSON list of them, given inline, as `@file.json`, or as `-` to read stdin. They apply in order, each seeing the ones before it, and all of them apply or none do.

```
{"set": path, "value": v}    set or replace; missing maps are created
{"add": path, "value": v}    append to a list, or insert before the item a path names
{"rm": path}                 remove
{"shift": t, "by": s}        move everything at or after t by s seconds (see Moving time)
```

A filter in a `set` or `rm` path edits every match.

The result is checked first. It is refused, with nothing written, if it would add a problem. Otherwise it prints:

- `written:` for each expression a `set` or `add` wrote, with what it replaced, so a rewrite that leaves every value the same still shows;
- what changed on screen: params, shot spans, `<span> changed by up to: camera.distance -38.4, ...` (the largest change in each field over that span), titles, `script changed|moved|added|removed` action by action, and cues grouped by sound, with even runs written `15..17.5 every 0.5` and moves as `old times → new times`. `keys (from typing)` are the clicks typing and key presses add by themselves.

Shots are kept in time order. `--dry` previews without writing; `--force` writes despite new problems. A `--dry` sees only the ops given with it, so preview steps that depend on each other (a param, then an expression that reads it) together in one list.

```
film apply f.json '{"set":"shots.found.set.camera.distance","value":"hero.camera.distance - 20"}'
film apply f.json '[{"set":"script.actions[do=key,at=17.2].id","value":"escape"},{"set":"cues[track=keys,at=17.2].at","value":"script.escape.at"}]'
film apply f.json '[{"set":"script.actions[do=pointer,to=[304,363]].duration","value":1.8},{"set":"script.actions[do=pointer,to=[304,363]].to","value":[320,380]}]'
film apply f.json '[{"add":"cues","value":{"at":20,"track":"ticks","gain":0.5}},{"add":"cues","value":{"at":20.5,"track":"ticks","gain":0.5}}]'
film apply f.json '{"add":"shots","value":{"id":"linger","start":23,"pose":"hero","set":{"dof.blur":0.02}}}'
film apply f.json '{"add":"shots.linger.titles","value":{"text":"Found it","style":"caption","opacity":"ramp(local, 0, 1) * (1 - ramp(local, duration - 0.5, duration))"}}'
film apply f.json '[{"set":"cues[track=ticks,at=20..21].gain","value":0.4},{"rm":"cues[track=room]"}]'
film apply f.json '[{"set":"params.push","value":{"label":"Push-in","value":80,"min":0,"max":200,"step":5,"unit":"pt"}},{"set":"shots.linger.set.camera.distance","value":"hero.camera.distance - $push"}]'
film apply f.json '[{"shift":23,"by":2},{"add":"shots","value":{"id":"pause","start":23,"pose":"hero"}}]'
```

In PowerShell, write long or quote-heavy ops to a file and pass `@ops.json`, or pipe a here-string to `-`.

## Adjusting a frame

```
film adjust <film> <t> <field>=<value>... [--dry]   film adjust f.json 13 camera.distance=800 camera.azimuth=-20
```

It makes the frame at `t` read as given, by changing the one written value behind each field, and says which. That value is the shot's own `set`; without one, the pose the shot holds, or the nearer end of its `move`; and for a grade or window field that only `base` has, `base`. Moves and modifiers in between are accounted for. A number is replaced, a value that is just `$param` changes the param, within its range, and any other expression gets a trailing `+ n`. A `set` that builds on a pose's same field changes the pose. A pose that inherits the field gets its own value.

A pose is often shared, so other shots can change too; `--dry` says what would be written. Vector fields are given by member: `camera.target.x=640`.

## Moving time

```
film shift <film> <t> <seconds> [--dry]   the shift op on its own; negative moves earlier
```

A shift moves shot starts, literal cue and action times, the duration, and literal times in `ramp(t, …)`, `progress(t, …)`, `min(t, …)` and `max(t, …)`. Times written as expressions follow what they read. Use it to make room for a shot or to shorten one: the shot that spans `t` gets longer or shorter.

It lists what it moved, with the new times, then anything that did not simply move with it, and why: a cue tied to something before `t`, or a field that changed before `t` because a shot there got longer or shorter. Fields that read `t` themselves (a modifier's slow drift) keep running on film time; it says which the first time, and after that only that they are as before.

In bash, single-quote any value with `$` in it, or the shell replaces `$name` with nothing. PowerShell does the same inside double quotes.
