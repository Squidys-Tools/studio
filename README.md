# studio

A standalone, agent-first film studio. A Rust core renders HTML/CSS **copies** of app UI with its own Blitz fork, films them through a Vulkan 3D stage (camera, depth of field, bloom, titles), mixes deterministic synthesized sound, and exposes everything as JSON commands over a local pipe or socket so agents and the UI drive the same API. It is a Rust port of inkling's TypeScript `tools/studio` (see `docs/port-plan.md`).

It runs on Windows and Linux. There is no upstream remote project; this repository is the whole thing.

## Layout

- `crates/film` — the film core: films as one JSON file, the timeline, expressions, `film` CLI.
- `crates/sound` — the deterministic sound core: synthesized cues, mixer, reverb, mastering, R128 loudness, `studio sound`.
- `crates/stage` — the Vulkan film renderer: 3D scene, lens, post passes.
- `crates/studio` — the studio binary: copy rendering, playback, render/copy/sound CLI commands, the API method handlers.
- `crates/api` — the command API transport: `studio serve` (named pipe or Unix socket, + stdio), `studio call`, JSON-RPC framing, jobs.
- `ui/` — the UI, in Odin: open a film and scrub through it. A client of `studio serve`; see `docs/ui.md`.
- `copies/` — HTML/CSS copies of app UI (currently the inkling copy). The demo pictures in
  `copies/inkling/assets/image-*` are plain gray placeholders: the originals were
  third-party images cached from the web by inkling's demo seed and are not licensed for
  redistribution, so they were replaced with same-size, same-format gray rectangles when
  this repository was published. Layout, anchors and rendering behavior are unchanged;
  only the image content is blank.
- `fixtures/` — test films, copy fixtures, fonts, sound reference clips.
- `vendor/` — the Blitz, Stylo, Taffy and vello_cpu forks. They are edited in place like our own code; `docs/renderer.md` lists every patch.
- `tools/reference/` — capture and scoring scripts that record reference material from a real app.
- `docs/` — the design documents. Read these first: `port-plan.md` (what moves where and what is still unported), `copy-format.md`, `renderer.md`, `film.md`, `stage.md`, `film-cli.md`, `sound.md`, `api.md`, `ui.md`, `bloodshot.md` (the optional effects).
- `docs/work-log/` — status notes and worker briefs from past development waves, kept for context. They describe work already merged; treat them as history, not as instructions.

## Requirements

- **Windows or Linux**, x86_64.
- **On Linux, the fontconfig and OpenSSL headers** (`apt install pkg-config libfontconfig1-dev libssl-dev`).
- **A Vulkan 1.3 driver.** Any current graphics driver has one. The tests and `--software` render on the CPU instead, with Mesa's lavapipe: on Ubuntu, `apt install mesa-vulkan-drivers`; on Windows, install [MSYS2](https://www.msys2.org), run `tools/lavapipe.ps1`, and put the folder it names first on PATH.
- **Rust.** On Windows the GNU toolchain, `stable-x86_64-pc-windows-gnu`, never MSVC; on Linux, stable. Verified with rustc 1.100.1; 1.99.1 also worked. The toolchain is not pinned in the repo, so check `rustup show active-toolchain` before long builds: if it changed under you, a full rebuild follows.
- **ffmpeg and ffprobe on PATH** for video output and its tests.
- **glslangValidator** (`apt install glslang-tools`), only to edit a shader: run the `build.sh` beside it and commit what it writes.
- **For the UI, [Odin](https://github.com/odin-lang/Odin/releases/tag/dev-2026-12) `dev-2026-12` on PATH.** On Windows it also needs a MinGW-w64 gcc on PATH, such as MSYS2's `mingw-w64-ucrt-x86_64-gcc`; SDL3 comes with Odin. On Linux it needs clang, which Odin links with, and SDL 3.4: `libsdl3-dev`, or built from source on Ubuntu 24.04, which has no package.
- Not needed for normal work, only for regenerating reference material: **bun** and **electron** (`package.json`, run `npm install`/`bun install` first; `node_modules` is not committed), and a checkout of the **inkling** app (which is not in this repository). The reference trailer video and its frames are not in the repo either; scoring against them is only possible where they exist locally.

## Build, test, render

```sh
cargo build --release
cargo test --release                                # debug is too slow
cargo test --release --workspace --offline --locked # the full suite, once at the end
```

If `rustc` fails with `STATUS_DLL_INIT_FAILED`, rerun it; that is a transient Windows failure.

GitHub Actions runs the full suite on Windows and Linux for every pull request and every push to `main`
(`.github/workflows/test.yml`). The runners have no GPU, so this covers
software Vulkan only; check hardware GPU output on a real machine.

Build and run the UI:

```sh
ui/build.sh                                         # on Windows, ui/build.ps1
target/release/studio-ui fixtures/film/inkling.film.json
target/release/studio-ui fixtures/film/inkling.film.json --at 12.5 --shot ui.png   # what it looks like, with no display
```

Render the inkling trailer film (the copy fixtures are the stand-in app):

```sh
target/release/studio render fixtures/film/inkling.film.json out.mp4 --twin copies/inkling/index.html
target/release/studio render fixtures/film/inkling.film.json out.mov --twin copies/inkling/index.html   # ProRes 4444
target/release/studio render fixtures/film/inkling.film.json clear.mov --twin copies/inkling/index.html --transparent   # see-through round the window
target/release/studio copy copies/inkling/index.html out-copy 1440 900 2                                # layer render: color/base/anchor/id/text pngs + boxes.json
target/release/studio sound fixtures/film/inkling.film.json out.wav --stems stems
target/release/film show fixtures/film/inkling.film.json
```

A video render keeps what it encoded in `.scratch/render-cache/`, so rendering again only draws the seconds that changed (`docs/stage.md`, "Re-rendering"). `--cache <dir>` puts the cache elsewhere and `--no-cache` renders in one pass without it.

Drive the API:

```sh
target/release/studio serve                # long-lived, on \\.\pipe\studio or $XDG_RUNTIME_DIR/studio.sock
target/release/studio call film.look '{"film":"fixtures/film/inkling.film.json","t":12.5}'
target/release/studio api methods
```

## Current state

Everything below is merged on `main` and covered by tests; the full suite last passed at 177 tests, 0 failures, 1 ignored (a manual timing measurement).

- Film core, film CLI, copy rendering with layers and anchors, copy playback with a scripted twin clock, animated elements, sub-pixel layout.
- The Vulkan stage with depth of field, bloom, grade and titles. It replaced a D3D11 one and is held to the same reference images; it has not yet been checked on a hardware GPU.
- Sound core that nulls against inkling's real browser engine at -78 dB on the full trailer print; ProRes `.mov` output verified end to end.
- Re-rendering a video reuses every second of it that did not change: on software Vulkan the inkling trailer at 1080p took 174 s from nothing, 11 s unchanged and 34 s after an edit to one shot. Not yet measured on a hardware GPU.
- The command API: pipe or socket + stdio transport, jobs with progress and cancel, `film.*`, `copy.frame`, `stage.frame`, `copy.sequence`, `render.start`, `sound.bounce`, `twin.score`. Frame caches invalidate when a copy's CSS, images or fonts change. Interactive `stage.frame` calls reuse a cached stage (about 4x faster on the software rasterizer, 10x on hardware). The pipe or socket is locked to the user who started the server.
- The first version of the UI (`docs/ui.md`), on Windows and Linux.
- Copy-vs-reference parity for the inkling trailer: the copy-fix wave brought the whole-video `twin score` mean from 2.41 to 2.32 (see the wave notes in `docs/work-log/` for what the score means and what was fixed).

Not yet ported or started (see `docs/port-plan.md`):

- The rest of the UI: it opens films, scrubs and shows what a frame is made of, but does not play them with sound or edit them. It has run on software Vulkan only, and on Windows only in CI and under Wine.
- Shared Vulkan images between server and UI.

Known gaps and follow-ups:

- Copy layer filtering does not propagate into subdocuments.
- Playback of the ProRes `.mov`, opaque or transparent, in video editors is untested. There is no transparent format for the web (WebM with alpha).
- Blitz gaps are catalogued in `docs/renderer.md`.

## Branches

`main` is the trunk. The `wave/*`, `wave3/*` and `t3/*` worker branches from past waves are merged into `main`, so nothing depends on keeping them. `backup/animated-before-split` is a backup of work that landed on `main` in split form; it is superseded but preserved.

## License

MIT, see `LICENSE`. The forks in `vendor/` and the bundled fonts keep their own licenses, found beside them.
