## Editing

```
film apply <film> <ops> [--dry] [--force]
```

`<ops>` is one JSON op or a JSON list of them, given inline, as `@file.json`, or as `-` to read stdin. They apply in order, each seeing the ones before it, and all of them apply or none do.

```
{"set": path, "value": v}    set or replace; missing maps are created
{"add": path, "value": v}    append to a list, or insert before the item a path names
{"rm": path}                 remove
{"shift": t, "by": s}        `film shift` as an op: move everything at or after t by s seconds
```

The result is checked first. It is refused, with nothing written, if it would add a problem. Otherwise it prints what changed on screen. Shots are kept in time order. `--dry` previews without writing; `--force` writes despite new problems.

Cues can be picked by what they are instead of by index: `cues[track=ticks,gain=0.9]` in a `set` or `rm` path means every cue that matches, and `at=15..18` matches resolved times. Keys are `at`, `track`, `gain` and `note`. Indexes move when cues are added or removed, so prefer a filter.

```
film apply f.json '{"set":"shots.found.set.camera.distance","value":"hero.camera.distance - 20"}'
film apply f.json '[{"set":"script.actions.6.id","value":"enter"},{"set":"cues.26.at","value":"script.enter.at + 0.3"}]'
film apply f.json '[{"add":"cues","value":{"at":20,"track":"ticks","gain":0.5}},{"add":"cues","value":{"at":20.5,"track":"ticks","gain":0.5}}]'
film apply f.json '{"add":"shots","value":{"id":"linger","start":23,"pose":"hero","set":{"dof.blur":0.02}}}'
film apply f.json '[{"set":"cues[track=ticks,at=20..21].gain","value":0.4},{"rm":"cues[track=room]"}]'
film apply f.json '[{"shift":23,"by":2},{"add":"shots","value":{"id":"pause","start":23,"pose":"hero"}}]'
```

In PowerShell, write long or quote-heavy ops to a file and pass `@ops.json`, or pipe a here-string to `-`.
