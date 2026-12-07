## Editing

Verbs edit the film in place. Each write is checked first and refused, with nothing written, if it would add a problem. Otherwise it prints what changed on screen. `--dry` previews without writing; `--force` writes despite new problems.

```
film set <film> <where> key=value...       set keys at a place
film unset <film> <where> key...           remove keys
film add <film> <kind> [name] key=value... add a shot ID, pose NAME, param NAME, cue, title SHOT or action
film rm <film> <where>                     remove a place
film shift <film> <t> <seconds>            move everything at or after t later (negative: earlier)
film batch <film> '<lines>' | @file | -    verb commands without `film <film>`, one per line; all or none
```

Places: `film`, `base`, `mod`, `def`, `pose:NAME`, `shot:ID`, `shot:ID:def`, `param:NAME`, `cue:N`, `action:N` or `action:ID`, `title:SHOT:N`, and `cues:FILTER` for every cue that matches, such as `cues:track=ticks,gain=0.9` or `cues:track=ticks,at=15..18` (resolved times).

Values are a number, `[x, y]` or an expression. Quote any value with spaces.

- On a shot, a frame state field goes into its `set`. `from=`, `to=` and `k=` edit its move, and `pose=` makes it hold a pose.
- `add cue track=ticks from=18.1 to=22.3 every=0.7 gain=0.55` adds a series, inclusive.
- `shift` moves shot starts, cue and action times, the duration, and literal times in `ramp(t, …)`, `progress(t, …)`, `min(t, …)` and `max(t, …)`. It then lists anything that did not follow.

```
film set f.json shot:found camera.distance="hero.camera.distance - 20"
film add f.json shot linger start=23 pose=hero dof.blur=0.02
film add f.json title black text="Available now" opacity="ramp(t, 31, 32)" style=url
film set f.json action:6 id=enter
film batch f.json 'set pose:hero light.peak=1.2
rm cues:track=ticks,at=23..24'
```

In PowerShell, pass several lines to `batch` as a here-string piped to `-`, or as `@file`.
