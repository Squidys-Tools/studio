# The command API

Everything studio can do is a command: a name, JSON params and a JSON result. The Odin UI and agents use the same commands, so the API is complete by construction: a UI feature that needs something new adds a command, and agents get it too. It replaces inkling's Vite routes (`server/`) and its module seams (`src/contracts.ts`).

## Reaching it

```
studio serve [--pipe <name>] [--stdio] [--root <dir>]
studio call <method> [<params> | @file.json | -] [--root <dir>] [--text]
studio api methods | schema | odin
```

- `studio serve` is a long-lived process with one session. It listens on the Windows named pipe `\\.\pipe\studio` (or `\\.\pipe\<name>`), and elsewhere on the Unix socket `$XDG_RUNTIME_DIR/studio.sock` (or `<name>.sock` there; a `<name>` with a `/` is a path; without a runtime directory, `studio-<uid>/` in the temp directory). It prints that name on its first line. Several clients may connect at once. With `--stdio` it also serves one client on stdin and stdout, for an agent or a test that spawns it; stdout then carries only the protocol, so the pipe name goes to stderr, and the server stops when stdin closes.
- `studio call` runs one command in a fresh in-process session and prints the result as JSON, or with `--text` only its `text`. It exits 0 on success, 1 when the command fails (the error object is printed) and 2 on bad usage: no method, params that are not JSON, an unknown method, or params that don't match the schema. A job method waits for its job, prints its progress to stderr, and prints the job's result (`job.done`) or its error. It is what an agent uses from a shell.
- `studio api schema` prints a JSON Schema for every method's params, result and event. `studio api odin` turns it into the Odin types the UI uses, `ui/api/api.odin`.

`--root` is the project directory that relative paths resolve against; it defaults to the current directory.

Nothing listens on the network. A pipe is local to the machine, and the server gives it a DACL that lets in only the user who started it and SYSTEM (a pipe's default security would also let Everyone read it). A socket has mode 0600, and the server also turns away a client that is neither that user nor root. The pipe also refuses a client that reaches it over the network, as `\\host\pipe\studio`.

A client checks the server too, before it sends anything: a pipe or socket name that no server holds yet can be taken by another user's process. On Windows the pipe's owner must be the client's own user (the server writes it explicitly), and the pipe is opened with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` so the server cannot act as the client. Elsewhere the peer's uid on the socket must be the client's own, or root's. Rust clients get this from `api::serve::connect`; a client in another language does the same.

## Wire format

JSON-RPC 2.0, one JSON object per line, UTF-8, `\n` terminated. Any JSON-RPC client works.

```
> {"jsonrpc":"2.0","id":1,"method":"film.look","params":{"film":"fixtures/film/inkling.film.json","t":12.5}}
< {"jsonrpc":"2.0","id":1,"result":{"text":"...","frames":[{"t":12.5,"camera":{...}}]}}
< {"jsonrpc":"2.0","method":"event","params":{"kind":"job.progress","job":3,"done":120,"of":816}}
```

- Requests from one client run in order. Long work (renders, sequences, scores) starts a **job** and returns its id at once; the job reports through events.
- Events are notifications with method `event`. Every client receives job events for the jobs it started, and every client receives `film.changed`.
- Errors use JSON-RPC codes: -32700 unparsable line, -32600 not a request (a batch too: send one request per line), -32601 unknown method, -32602 params that don't match the schema, -32603 a handler that panicked (a bug). A command that runs and fails returns code 1 with the same message the CLI would print, and structured detail (problems with their locations) in `data`: `{problems: [{at, msg}]}`.

## Results carry text

Every result has `text`: the lines the matching CLI command prints, for agents and logs. Fields beside it carry the same facts as data, for the UI. The CLI commands (`film look`, `film apply`, ...) and their API methods run the same code, so their text cannot drift apart.

## Session state

- **Films** are named by path, relative to the root. The session parses a film once and reparses it when its file changes on disk; when that happens, it sends `film.changed {film}`, with `film` the path relative to the root, written with `/`. `studio serve` looks for changes every 250 ms, and any request for a film looks too. An `apply` or `shift` from any client that writes the file also sends it.
- **Copy players** are cached by (copy, width, height, scale), so scrubbing a copy pays for loading it once. A Blitz document cannot move between threads, so each player lives on a thread of its own; the session keeps the last four used. A player whose HTML changed on disk loads again, and so does one whose fetched local files changed: Blitz records the `file:` resources it actually fetches (linked or imported stylesheets, images and fonts), and studio adds sprite sheets, rather than guessing at URLs in the HTML. Remote and `data:` resources are not local files. The film reads the anchors the copy measured at load, as `studio copy --at` and `studio render --at` do, so a player that played other frames gives the same frame as a fresh one.
- **Stages** for `stage.frame` are cached by (width, height, taps, msaa, software), so scrubbing a film pays for the Vulkan device and pipelines once. A stage may move between threads but renders one frame at a time, so each has a mutex; the session keeps the last two used. A render error or panic drops the stage rather than reusing it in an unknown state. `render.start` makes its own, so a long render does not hold an interactive stage.
- **Frames** come back as file paths under `.scratch/api/` in the root, relative to the root and written with `/`, named by a hash of what made them: the method, the build's commit, the film's text, the copy's or twin's bytes, the contents of the local files a copy or copy twin fetched, the time and every param. Repeating a request reuses the file, and `reused` says so; a film, copy or copy asset changed on disk hashes differently, so a stale frame is never served. Asset bytes are rehashed only when a file's size or modification time changes, so a repeat stats the files rather than reading them all again. Files are written whole (to a `.partial` name, then renamed). When the frames and mixes there pass 1 GiB, the ones unused the longest are deleted, though none asked for in the last two minutes; copy one that should stay. A later version will hand the UI shared Vulkan images instead; the params will gain a `share` flag, and paths will stay for agents.
- **Jobs** have an id, a kind, a status (`running`, `done`, `failed`, `cancelled`) and progress. `jobs.list` shows them and `jobs.cancel` stops one.

## Methods

Version 1 has these methods. Each is a thin layer over code the CLI already has.

| Method | Params | Result |
|---|---|---|
| `api.version` | | `{version, commit}` |
| `api.methods` | | names with one-line descriptions |
| `api.schema` | | `{text, schema}`: the JSON Schema |
| `server.shutdown` | | stops a `serve` process once running jobs are cancelled |
| `jobs.list` | | `{jobs: [{id, kind, status, done, of}]}` |
| `jobs.cancel` | `{job}` | `{status}` |
| `project.list` | | `{text, root, films: [{path, title, duration, copy?, problem?}], copies: [{path, name}]}`: every `*.film.json` and every copy (`copies/<name>.html` or `copies/<name>/index.html`) under the root. A film's `copy` is the one it is named after, for `twin`; `problem` is why it does not load |
| `film.show` | `{film, paths?}` | `{text, values?: [{path, value}]}` |
| `film.timeline` | `{film}` | `{text, duration, fps, shots, actions, cues}` with resolved times |
| `film.look` | `{film, t: number or list, fields?}` | `{text, frames}`: frame state per time |
| `film.check` | `{film}` | `{text, ok, problems}` |
| `film.diff` | `{a, b}` | `{text, same}` |
| `film.apply` | `{film, ops, dry?, force?}` | `{text, written, problems, newProblems, undo}`; ops as in docs/film-cli.md: one op, a list, or ops as text. `undo` is the ops that take the film back, as text for another `film.apply`, whose own `undo` does it again; empty when nothing changed |
| `film.shift` | `{film, t, by, dry?, force?}` | `{text, written, problems, newProblems, undo}` |
| `film.adjust` | `{film, t, values: {field: number}, dry?}` | `{text, written, values, undo}`: makes the frame at `t` read as given, as `film adjust` does; `values` is what the fields read now |
| `film.params` | `{film}` | `{text, params: {name: {value, min, max, step, unit, label}}}` |
| `copy.frame` | `{copy, film?, t?, width, height, scale}` | `{text, path, width, height, boxes, reused}`: the copy's color layer at film time t (0 by default), as `studio copy --film --at` paints `color.png`; without a film, the copy as it loads. `width` and `height` are device px; `boxes` has `boxes.json`'s facts, with `anchors` a list in paint order, each with its `name` |
| `copy.sequence` | `{copy, film, frames, fps, width, height, scale, out, crop?: [x, y, w, h], unique?}` | job; ends with the stats `studio copy --frames` prints, and `text`, that line |
| `stage.frame` | `{film, t, size: [w, h], twin?, pass?, taps?, software?, params?}` | `{text, path, width, height, reused}`: one film frame, or one pass of it (`scene`, `depth`, `coc`, `dof`, `bloom`, `final`), as `studio render --at` renders it |
| `render.start` | `{film, out, twin?, size?: [w, h], from?, to?, at?, audio?, silent?, taps?, software?, pass?, params?, cache?}` | job; as `studio render`, ending with `{text, frames, reused, seconds, out}`; a video's cache is under the root, and `cache: false` is `--no-cache` |
| `sound.bounce` | `{film, out?, stems?}` | job; as `studio sound`, ending with `{text, path, reused, duration, integrated, truePeak}`. Without `out` the WAV goes under `.scratch/api/`, and a film that has not changed is not mixed again |
| `twin.score` | `{reference, candidate, crops?, scale?}` | job; ends with the `studio twin score` JSON and `text`, the summary it prints to stderr; `crops` are `name=x,y,w,h`, as `--crop` takes them |

`copy.frame` and `stage.frame` answer `text` `wrote <path>` or `reused <path>`; the CLI has no command that writes one frame there. The jobs' `text` is the line their command prints.

Playback is not a command. The client that owns the sound card owns the clock, so the UI plays the mix from `sound.bounce` and asks for frames ahead of it (docs/ui.md).

A job method answers at once with `{text, job}`. Job events: `job.progress {job, done, of}`, then exactly one of `job.done {job, result}`, `job.failed {job, error}` (an error object) or `job.cancelled {job}`. Progress only grows, and is sent about once a percent. `copy.sequence` and `render.start` report a step per frame and stop between frames when cancelled: a sequence then leaves no `manifest.json` (as one that fails), and a render kills the `ffmpeg` it spawned and removes what it wrote, video or frames, as it does when it fails. `sound.bounce` mixes in one step, so a cancel stops it only before it starts. The last event goes out before the answer to anything that reads the job's new status: a client that cancels hears `job.cancelled` before the answer to `jobs.cancel`, which waits up to 30 s for the job to stop, and `jobs.list` after the last event shows the job ended.

`api.schema` (and `studio api schema`) has `methods.<name>.params`, `.result` and, for a job, `.jobResult`; `event`, the params of every event; `error`; and `$defs`, which every `$ref` points into.

## Code

- `crates/api`: the session, the method registry (name, params type, result type, handler), the jobs, the JSON-RPC framing, the pipe, socket and stdio servers, and the schema, with the methods that need only `film` (`api.*`, `server.*`, `jobs.*`, `project.*`, `film.*`). Param and result types derive `serde` and `schemars`, so the schema comes from the same types the handlers use. The pipe server is tokio's `net::windows::named_pipe`.
- Methods that need the renderer and scorers live in `crates/studio/src/methods/` (`frames.rs` for `copy.frame` and `stage.frame`, `work.rs` for the jobs), which adds them to the registry, since `studio` depends on `api` and not the other way round. Handlers call into `film`, `sound` and `studio`. Where a CLI command only prints, it is split into a function that returns its text and data, with the CLI printing that: `sequence::play_sequence`, `render::render_film` and `sound::cli::bounce`, each taking a callback told every frame that can stop it. Session state that `studio` keeps, such as its copy players and stages, lives in `Session::extra`.
- The `studio` binary dispatches `serve`, `call` and `api` to `crates/api` with that registry.

## Tests

- Framing: every error code, notifications, a malformed line not ending the connection.
- Each method called in-process against the fixture films and copies: the frames are the CLI's pixels, a repeated frame is reused without painting, a changed film, copy or copy asset is not served stale, a cancel stops `copy.sequence` and `render.start` mid-job, and bad input fails.
- CLI parity: `studio call film.look` text equals `film look` output, and the same for the other film commands and the jobs, with times masked.
- End to end: spawn `studio serve --pipe <unique>`, connect two clients, run `film.look`, an `apply` that sends `film.changed` to both, a job with progress events, `copy.frame` twice, a `copy.sequence` job, a cancel, and `server.shutdown`. The test sets `STUDIO_API_TEST_JOB_STEP_MS`, which slows every job step, so the job it cancels is still running.

## Later

- Shared Vulkan images for `stage.frame` and the twin, for the UI.
