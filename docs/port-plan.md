# Porting inkling's `tools/studio`

The source is `tools/studio/` in the inkling repo: about 32.6k lines of TypeScript, 6.6k of them tests. Each part goes to one target below. **Drop** means it only exists because the studio drives a live Chromium page.

| Source | What it is | Target |
|---|---|---|
| `src/film/` (types, timeline, ease) | Film contract: `shotAt(film, t)` returns a `FrameState` | **core**: a deterministic timeline in Rust |
| `films/inkling.ts`, `*.params.json` | The trailer: shots are TS closures that return state patches | **core**: shots become data, or a small expression form, so agents can edit them |
| `src/clock/virtualClock.ts` | Patches timers, rAF and Web Animations to fake time | **drop**: CSS variables set per frame replace it |
| `src/twin/page.ts`, `director.ts`, `pointer.ts` | Hover emulation, synthetic input and image waits on the live app | **copy renderer**: `CopyPlayer` declares script state on a copy; the action script is in **core**, and the pointer is a copy layer |
| `src/twin/frames.ts`, `render/capture.ts`, `electron-capture.cjs` | Frame store and the Electron frame capture | **ported** as `CopyPlayer` feeding `studio render`; still to do: the manifest and source-hash frame cache |
| `render/render.ts`, `ffmpeg.ts` | Offline render CLI piping raw RGBA to ffmpeg (H.264 CRF 14 or ProRes 4444, BT.709) | **ported**: `studio render`; ffmpeg arguments match, without the WebGL `vflip` |
| `server/` | Vite routes: film params, twin frames, capture with SSE progress | **command API**: these routes are its first draft |
| `src/stage/` | 3D set: window slab, surface, key light, physical 36 mm lens | **ported**: `crates/stage` HLSL scene pass and Rust lens/geometry |
| `src/post/` (pipeline, math) | Depth of field (thin-lens CoC, 256-tap gather), bloom chain, grade | **ported**: `crates/stage` HLSL post passes; pure math tests in Rust |
| `src/post/titles.ts` | Canvas2D titles lockup (DM Sans / DM Mono) | **ported**: `crates/studio::titles` renders HTML copies through Blitz |
| `src/sound/` | Deterministic synth, mixer, reverb, master, R128 meter, WAV | **core**: Rust DSP. Replace Web Audio's convolver, compressor and waveshaper |
| `src/ui/` | React studio (14k lines) | **UI**: Odin, as one API client. Port the pure math in `*/math.ts`, `projection.ts` and `gizmos.ts` to core |
| `src/contracts.ts` | Module seams | **command API** schema |

## UI decision

The UI is Odin on D3D11, running as a separate process that talks only to the command API. Reasons:
- It shares the film renderer's D3D11 device and textures directly.
- It compiles fast.
- The process boundary keeps the API complete for agents.

Other options and why not:
- **HTML/CSS on Blitz:** wgpu, which Blitz's GPU renderer uses, has no D3D11 backend, and Blitz is unproven as an interactive editor.
- **GPUI:** pre-1.0 and hard to embed an outside texture in.

Odin types are generated from the API schema. The current React studio's screens are captured as references, and `studio twin diff` holds each Odin screen to them; design values come from inkling's token file, not retyped.

## Data model to carry over

- `FPS = 24`, output 3840×2160, twin 1440×900 at 2×. World space is Y up, with the window in the XZ plane at X = x − 720, Z = y − 450.
- `Film { id, title, duration, base, params, shots, twin, cues }`. A `Shot { start, end, at(ctx) → StatePatch }` patch merges one level deep.
- `FrameState { camera{focalLength, distance, elevation, azimuth, roll, target}, dof{focusDistance, blur}, light{centre, sigma, range}, grade{exposure, bloom, shoulder, vignette, grain, fade}, window{subpixel, glassSheen, lift}, twinTime, titles[] }`.
- Twin actions are `pointer`, `click`, `type`, `key`, `capture`, `scroll` and `navigate`, each with an `at` time. In the port they become state and variable changes on copies.
- `Cue { at, track: ticks|keys|ink|pull|swell|room, note?, gain? }`.
- Film targets such as `HERO_CARD` are coordinates measured by hand today. With copies they become `data-anchor` names, and the renderer's `boxes.json` supplies their positions.

## Tests worth carrying

The pure-math tests port as written, as Rust tests: `post/math`, `stage/lens`, the film timeline, the sound DSP (11 files), and the UI math. The manual Electron checks are replaced by golden-image tests of the D3D11 passes.
