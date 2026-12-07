## Editing

Every edit is checked first. It is refused, and nothing is written, if it would add a problem; otherwise it prints what changed on screen.

```
film set <film> <where> key=value...
film unset <film> <where> key...
film add <film> shot <id> start=.. (pose=P | from=A to=B k=EXPR) [name=..] [field=value...]
film add <film> pose <name> [extends=P] [field=value...]
film add <film> param <name> value=.. min=.. max=.. [label=..] [step=..] [unit=..]
film add <film> cue at=.. track=.. [gain=..] [note=..]
film add <film> title <shot> text=.. opacity=.. style=..
film add <film> action at=.. do=.. [id=..] [key=value...]
film rm <film> <where>
```

`where` is one of `film base mod def pose:NAME shot:ID shot:ID:def param:NAME cue:N action:N|ID title:SHOT:N`. On a shot, `start name pose from to k` are the shot's own; any frame state field is set for that shot. A value is a number, `[x, y]` or an expression; quote it for the shell. `--dry` previews without writing; `--force` writes despite new problems.

```
film set f.json shot:found camera.distance="hero.camera.distance - 20" start=20
film add f.json cue at=20 track=ticks gain=0.5
```
