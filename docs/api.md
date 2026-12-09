# The command API

Everything studio can do is a command: a name, JSON params and a JSON result. The Odin UI and agents use the same commands, so the API is complete by construction: a UI feature that needs something new adds a command, and agents get it too. It replaces inkling's Vite routes (`server/`) and its module seams (`src/contracts.ts`).

## Reaching it

```
studio serve [--pipe <name>] [--stdio] [--root <dir>]
studio call <method> [<params> | @file.json | -] [--root <dir>] [--text]
studio api methods | schema
```

- `studio serve` is a long-lived process with one session. It listens on the Windows named pipe `\\.\pipe\studio` (or `\\.\pipe\<name>`) and prints the pipe name on its first line. Several clients may connect at once. With `--stdio` it also serves one client on stdin and stdout, for an agent or a test that spawns it; stdout then carries only the protocol, so the pipe name goes to stderr, and the server stops when stdin closes.
- `studio call` runs one command in a fresh in-process session and prints the result as JSON, or with `--text` only its `text`. It exits 0 on success, 1 when the command fails (the error object is printed) and 2 on bad usage: no method, params that are not JSON, an unknown method, or params that don't match the schema. A job method waits for its job, prints its progress to stderr, and prints the job's result (`job.done`) or its error. It is what an agent uses from a shell.
- `studio api schema` prints a JSON Schema for every method's params, result and event. The Odin client's types are generated from it.

`--root` is the project directory that relative paths resolve against; it defaults to the current directory.

Nothing listens on the network. A pipe is local to the machine, and the server gives it a DACL that lets in only the user who started it and SYSTEM (a pipe's default security would also let Everyone read it).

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
- **Copy players** are cached by (copy, width, height, scale), so scrubbing a copy pays for loading it once.
- **Frames** come back as file paths under `.scratch/api/` in the root, named by a hash of what made them, so repeating a request reuses the file. A later version will hand the UI shared D3D11 textures instead; the params will gain a `share` flag, and paths will stay for agents.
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
| `film.show` | `{film, paths?}` | `{text, values?: [{path, value}]}` |
| `film.timeline` | `{film}` | `{text, shots, actions, cues}` with resolved times |
| `film.look` | `{film, t: number or list, fields?}` | `{text, frames}`: frame state per time |
| `film.check` | `{film}` | `{text, ok, problems}` |
| `film.diff` | `{a, b}` | `{text, same}` |
| `film.apply` | `{film, ops, dry?, force?}` | `{text, written, problems, newProblems}`; ops as in docs/film-cli.md: one op, a list, or ops as text |
| `film.shift` | `{film, t, by, dry?, force?}` | `{text, written, problems, newProblems}` |
| `film.params` | `{film}` | `{text, params: {name: {value, min, max, step, unit, label}}}` |
| `copy.frame` | `{copy, film?, t?, width, height, scale}` | `{path, width, height, boxes}`: the copy at film time t |
| `copy.sequence` | `{copy, film, frames, fps, width, height, scale, out, crop?, unique?}` | job; ends with the stats `studio copy --frames` prints |
| `stage.frame` | `{film, t, size, twin?, pass?}` | `{path}`: one film frame, or one pass of it |
| `render.start` | `{film, out, twin?, size?, from?, to?, silent?}` | job; as `studio render` |
| `sound.bounce` | `{film, out, stems?}` | job; as `studio sound` |
| `twin.score` | `{reference, candidate, crops?, scale?}` | job; ends with the `studio twin score` JSON and `text`, the summary it prints to stderr; `crops` are `name=x,y,w,h`, as `--crop` takes them |

A job method answers at once with `{text, job}`. Job events: `job.progress {job, done, of}`, then exactly one of `job.done {job, result}`, `job.failed {job, error}` (an error object) or `job.cancelled {job}`. Progress only grows, and is sent about once a percent. The last event goes out before the job's status changes, so a client that cancels hears `job.cancelled` before the answer to `jobs.cancel`, which waits up to 30 s for the job to stop.

`api.schema` (and `studio api schema`) has `methods.<name>.params`, `.result` and, for a job, `.jobResult`; `event`, the params of every event; `error`; and `$defs`, which every `$ref` points into.

## Code

- `crates/api`: the session, the method registry (name, params type, result type, handler), the jobs, the JSON-RPC framing, the pipe and stdio servers, and the schema, with the methods that need only `film` (`api.*`, `server.*`, `jobs.*`, `film.*`). Param and result types derive `serde` and `schemars`, so the schema comes from the same types the handlers use. The pipe server is tokio's `net::windows::named_pipe`.
- Methods that need the renderer and scorers live in `crates/studio/src/methods.rs`, which adds them to the registry, since `studio` depends on `api` and not the other way round. Handlers call into `film`, `sound` and `studio`. Where a CLI command only prints, it is split into a function that returns its text and data, with the CLI printing that.
- The `studio` binary dispatches `serve`, `call` and `api` to `crates/api` with that registry.

## Tests

- Framing: every error code, notifications, a malformed line not ending the connection.
- Each method called in-process against the fixture films and copies.
- CLI parity: `studio call film.look` text equals `film look` output, and the same for the other film commands.
- End to end: spawn `studio serve --pipe <unique>`, connect two clients, run `film.look`, an `apply` that sends `film.changed` to both, a job with progress events, a cancel, and `server.shutdown`. The test sets `STUDIO_API_TEST_JOB_STEP_MS`, which slows every job step, so the job it cancels is still running.

## Later

- Shared D3D11 textures for `stage.frame` and the twin, for the UI.
- Live playback with sound locked to it: `play.start {from}`, `play.stop` and a clock event.
- Generating the Odin client from `api.schema`.
