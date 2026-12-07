## Editing

```
film apply <film> <ops> [--dry] [--force]
```

`<ops>` is one JSON op or a JSON list of them, given inline, as `@file.json`, or as `-` to read stdin. All of them apply, or none do.

```
{"set": path, "value": v}    set or replace; missing maps are created
{"add": path, "value": v}    append to a list, or insert before the item a path names
{"rm": path}                 remove
```

The result is checked first. It is refused, with nothing written, if it would add a problem. Otherwise it prints what changed on screen. Shots are kept in time order. `--dry` previews without writing; `--force` writes despite new problems.

```
film apply f.json '{"set":"shots.found.set.camera.distance","value":"hero.camera.distance - 20"}'
film apply f.json '[{"set":"script.actions.6.id","value":"enter"},{"set":"cues.26.at","value":"script.enter.at + 0.3"}]'
film apply f.json '[{"add":"cues","value":{"at":20,"track":"ticks","gain":0.5}},{"add":"cues","value":{"at":20.5,"track":"ticks","gain":0.5}}]'
film apply f.json '{"add":"shots","value":{"id":"linger","start":23,"pose":"hero","set":{"dof.blur":0.02}}}'
```

In PowerShell, write long or quote-heavy ops to a file and pass `@ops.json`, or pipe a here-string to `-`.
