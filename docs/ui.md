# The UI

`ui/` is studio's window: open a film, see its frames, scrub through them, and change its camera and cuts. It is written in [Odin](https://odin-lang.org) and is a separate program that talks to `studio serve` through the command API (docs/api.md), so it does nothing an agent cannot. When it needs something new, that becomes a command first.

```
studio-ui [<film>] [--root <dir>] [--at <seconds>] [--software] [--pipe <name>] [--studio <path>]
          [--shot <out.png>] [--size <w>x<h>] [--scale <n>] [--validate]
```

Without a film it lists the project's. `README.md` says how to build it.

## Using it

- **Scrub** by dragging anywhere on the timeline. Frames shown meanwhile are 960×540 with a rougher blur; when the playhead rests, the frame is rendered at the size it is shown.
- **Play** with the space bar, with the film's sound. The picture follows the sound: where frames cannot be drawn in time, some are left out, and the top bar says how many a second are shown. They are 960×540, unless the machine can draw them at full size in time. Playing the same stretch again shows more of them, since it draws the ones it left out.
- **Zoom** the timeline with Ctrl and the wheel, move along it with the wheel, and press F to see the whole film again.
- **Edits show up by themselves.** Change the film's file or the copy's in an editor, or let an agent do it, and the window follows. A film that stops loading keeps its last good picture, with the error beside it.
- **Move the camera** on the picture itself: drag to turn it, drag with Shift or the middle button to slide it along, and use the wheel to come closer. In every case the picture follows the pointer.
- **Change a number** on the right by dragging it sideways, slower with Shift, or click it and type; Enter takes it and Esc does not.
- **Move a cut** by dragging the edge between two shots. With Shift, everything after it moves along and the film gets longer or shorter. The film's end drags too.
- **Undo and redo** go through every change made in the window, and a drag is one. The top bar says what a change wrote. Everything is in the film's file at once; there is nothing to save.
- The buttons right of the timecode show one **pass** of the frame: scene, depth, CoC, DoF or bloom.
- "Filming" at the top is the **copy** in the film's window. It starts as the one the film is named after.

| Key | |
|---|---|
| Space | play and pause |
| L | start over at the end of the film |
| M | mute |
| ← → | a frame back or on; with Shift, a second |
| ↑ ↓ | the previous or next shot |
| Home, End | the ends of the film |
| 1 to 6 | the passes, in the order of their buttons |
| F | the whole film in the timeline |
| Ctrl+Z | undo; with Shift, or as Ctrl+Y, redo |
| Ctrl+O | the list of films; arrows, Enter and Esc work in it |
| Ctrl+Q | quit |

## Seeing it without a display

`--shot out.png` draws the window to a file once everything in it has loaded, and exits: 0 if it shows the film, 1 with the reason on stderr if not. It needs no display or window system, so an agent can look at the UI it changed. `--size` and `--scale` set the window's size in CSS px and the device px in each. CI does this on Windows and Linux.

`--validate` turns on Vulkan's validation layers, prints what they say, and makes the exit code 1 if they said anything.

## How it works

**The server.** The UI starts its own `studio serve --stdio --pipe studio-ui-<pid>` from the `studio` beside it, and holds its stdin. The server stops when that closes, also when the UI crashes. The UI talks to a server only if it is the process it started or, with `--pipe`, one run by the same user (or root, on Linux).

**Two connections.** A server answers one client's requests in order, and a frame can take a second. Frames therefore have a connection of their own with a thread that asks for one at a time and decodes the PNG, and the timeline and inspector do not wait for it. Another thread reads the first connection. Both post to an inbox, and only the main thread touches the app's state.

**Which frame to ask for** is one pure function, `next_frame` in `frames.odin`: a preview at once, the full frame when the playhead has rested 0.12 s (0.4 s with the mouse held down), and no previews at all where full frames take under 40 ms. The server says when a film changes, but not when a copy does, so the frame on show is asked for again every second. If the answer names another file, everything seen so far is out of date.

**Playing** is in `playback.odin`. The sound is the film's mix from `sound.bounce`, asked for as soon as a film opens or changes, so playing starts at once; a film that changes while it plays goes on in the new mix. The sound card is the clock: `clock_follow` keeps the film's time to what it has played, and without a sound card the time runs on its own. `next_play_frame` chooses which frame to ask for, up to two seconds ahead of the playhead. Playback stops at a frame that does not render, and shows why. A copy edited while the film plays is noticed when it stops.

**Editing** is in `edit.odin`. A change is a `film.adjust` or `film.apply` to the server, one at a time; while a drag goes on only its newest values wait. The film decides what is written: usually the pose the shot is at or closest to, so the shots that share the pose change with it and the cuts between them stay smooth (docs/film-cli.md, "Adjusting a frame"). Each answer brings the ops that undo it, which is all the undo list holds. A drag changes the film faster than frames come, so a frame of the film a moment ago is shown until a newer one is there. The sound is mixed again once nothing has changed for 0.7 s.

**Frames seen** stay on the GPU, up to 512 MB, so going back over them is instant.

**Drawing.** `gfx/` is a small Vulkan 1.3 renderer: rounded boxes, text from a glyph atlas, and images, all as instances of one quad and one pipeline. The window draws only when something happens. `ui.odin` has the few controls, in immediate mode. Colors, sizes and fonts are inkling's dark theme (`theme.odin`).

## Code

| | |
|---|---|
| `main.odin` | arguments, the window, input, `--shot` |
| `app.odin` | the app's state, and what to do with each answer |
| `server.odin` | starting and connecting to `studio serve` |
| `frames.odin` | asking for frames and keeping them |
| `edit.odin` | changing the film: the camera, numbers, cuts, undo |
| `playback.odin` | the sound, the clock and which frames to play |
| `views.odin`, `timeline.odin` | what is on screen |
| `ui.odin`, `theme.odin` | the controls and their look |
| `api/` | the API client: the pipe or socket, JSON-RPC, and `api.odin`, its types |
| `gfx/` | the renderer; after editing a shader run `gfx/shaders/build.sh` and commit `spv/` |

`api/api.odin` is generated. After changing an API method, run `studio api odin > ui/api/api.odin`; a test in `crates/studio/tests/api_odin.rs` fails until you do.

`odin test ui` and `odin test ui/api` run the unit tests, on Linux. Odin can only link them on Windows with Microsoft's tools, which we do not use. `ui/build.ps1` gets around that for the program itself: Odin writes an object file and gcc links it.

## Later

- Frames as shared Vulkan images instead of PNGs.
- Drawing several frames at once while playing: the copy, the stage and the PNG still wait for each other.
- More editing: adding, splitting and removing shots, params, cues and the script.
- Holding each screen to the React studio's with `studio twin diff`, as docs/port-plan.md plans.
