## Editing

```
film apply <film> <ops> [--dry] [--force]
```

`<ops>` is one JSON op or a JSON list of them, given inline, as `@file.json`, or as `-` to read stdin. All apply or none do.

```
{"set": path, "value": v}    set or replace; missing maps are created
{"add": path, "value": v}    append to a list, or insert before the item a path names
{"rm": path}                 remove
```

The result is checked first. It is refused, and nothing is written, if it would add a problem; otherwise it prints what changed on screen. Shots are kept in time order. `--dry` previews without writing; `--force` writes despite new problems.

```
film apply f.json '[{"set":"shots.found.set.camera.distance","value":"hero.camera.distance - 20"},{"add":"cues","value":{"at":20,"track":"ticks","gain":0.5}}]'
```
