# stage

`crates/stage` is the D3D11 film renderer. `Stage::new(width, height, Options { taps, msaa, warp })` creates a hardware device by default, or WARP with `warp`; tests use WARP at small sizes. `render(&StageState)` returns final RGBA8, top row first, and `render_pass` can stop at `scene`, `depth`, `coc`, `dof`, `bloom` or `final`.

The scene pass draws the ground plane and the extruded rounded-rectangle window into a half-float target with depth and MSAA. RGB is linear light and alpha is distance from the lens in pt. Post passes are fullscreen triangles: signed circle of confusion, golden-spiral depth of field, bloom prefilter/down/up, then the final exposure, filmic shoulder, vignette, sRGB encode, grain, fade and premultiplied title composite.

Scene uniforms are the view/projection matrices, `uLightCentre`, `uLightSigma`, `uLightRange` (`edge`, `peak`), `uLensPosition`, per-object `uColor` and `uParams` (lift for the surface; subpixel and glass sheen for the window). CoC/DoF uniforms are focus distance, focal length in pt and mm, aperture (`dof.blur`), px/mm, maximum CoC and output texel size. Bloom passes take texel size plus threshold 1 and knee 0.5 in the prefilter. The final pass takes resolution, exposure, bloom, shoulder, vignette, grain, fade and frame number.

World space is Y-up. Twin point `(x, y)` maps to `(x - 720, lift, y - 450)`, and baked window UVs are `((x+720)/1440, (z+450)/900)`, so v=0 is the twin's top row. D3D targets are already top-row-first: ffmpeg needs no `vflip`. Shader grain and DoF jitter use the WebGL fragment coordinate convention `(x, height-y)`, and DoF tap y offsets are negated in uv space. The twin texture is sRGB with generated mips and anisotropy 8; the 1×1 missing-frame placeholder is linear `[12,11,10,255]`.

`studio render <film.json> <out>` renders one PNG with `--at`, numbered PNGs to a directory, or streams RGBA to ffmpeg for `.mp4` (H.264 CRF 14) and `.mov` (ProRes 4444), with BT.709 conversion and bitstream tags. `--twin` accepts a copy HTML file or a 2880×1800 PNG. Titles are HTML rendered through the copy renderer at output size; DM Sans and DM Mono live in `fixtures/fonts/`.

Golden tests live in `crates/stage/tests/golden.rs` with references in `fixtures/stage/`. Set `STUDIO_UPDATE_STAGE_GOLDENS=1` and run `cargo test --release -p stage --test golden` to regenerate them.
