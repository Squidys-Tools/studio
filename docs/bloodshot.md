# The Bloodshot renderer

`studio render --renderer bloodshot` films the same film file through
[Bloodshot](https://github.com/anomalyco/bloodshot) instead of the Vulkan stage. It is
experimental: the Vulkan stage stays the default, and `stage.frame` always uses it.

What it adds today is `lifts` (`film.md`): elements of the copy raised off the window as their
own layers, with perspective, shadow and focus, which the Vulkan stage cannot draw. The UI
pixels still come from studio's copy player, so they are the copy's HTML and CSS.

## Setup (Linux)

Bloodshot is pre-alpha; studio is tested against commit `79f0a14`. Clone it outside this
repository and set up its toolchain as its README says, until
`./scripts/bloodshot build <film>` works. It needs `ffmpeg` on PATH and a Vulkan driver or
Mesa's lavapipe. Windows is not wired up: Bloodshot needs MSVC there, which studio does not
use.

```sh
export STUDIO_BLOODSHOT=/path/to/bloodshot
target/release/studio render fixtures/film/inkling-lift.film.json shot.mp4 \
  --twin copies/inkling/index.html --from 14 --to 22 --size 1920x1080 \
  --renderer bloodshot --shutter 4
```

`--bloodshot <dir>` overrides `STUDIO_BLOODSHOT`. `--shutter N` (1 to 16) takes N samples per
frame for motion blur, at about N times the time. The API's `render.start` takes `renderer`
and `shutter`, and reads the checkout from `STUDIO_BLOODSHOT` only.

`BLOOD_CC` and `FONTCONFIG_FILE` are passed through to Bloodshot's build and run.
`STUDIO_BLOODSHOT_KEEP=1` keeps each render's job folder in the temp directory.
With `STUDIO_BLOODSHOT` set, `cargo test --release` also compares a frame from both renderers.

## How it works

1. `crates/studio/src/bloodshot.rs` evaluates the film and plays the copy as the Vulkan path
   does, and writes a job folder: the window's picture per frame as lossless video, one
   video with alpha per lifted element, the title cards, and the camera, light and grade of
   each frame as numbers.
2. `crates/studio/bloodshot/studio_stage.blood` is copied into the checkout
   (`src/examples/studies/studio_stage.blood`) and built there once. A kernel in it draws the
   floor, window, depth of field and grade of `crates/stage`; Bloodshot corner-pins the
   lifted layers over that and adds their shadows.
3. studio encodes Bloodshot's lossless output with the settings and sound mix of any render.

## Differences from the Vulkan stage

- Depth of field takes 96 taps, not 256.
- Bloom is Bloodshot's, tuned to be close, not equal.
- A lifted element is blurred as one plane, by its distance at its centre, and has no
  subpixel grid or grain.
- A lifted element is drawn over everything on the window, including what the app draws over
  it there.
- `--pass` is Vulkan only.
