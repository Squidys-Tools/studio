# Task: verify ProRes `.mov` output end to end, and hardware-GPU renders

`studio render <film> out.mov` should write ProRes 4444 (`crates/studio/src/render.rs`: `prores_ks -profile:v 4 -pix_fmt yuv444p10le`, bt709 metadata). The API job `render.start` (`crates/studio/src/methods/work.rs`) should do the same. Only the ffmpeg argument list is unit-tested (`crates/studio/tests/render_args.rs`); nobody has rendered one.

1. Render a short `.mov` (about 2 s via `--from/--to`, a small even size) of a fixture film (see `films/` and `fixtures/film/`; ideally the inkling film with its copy as `--twin`) through the CLI and through `render.start` (via `studio call` or `studio serve --stdio`). Use `--warp` (software rasterizer) for determinism.
2. `ffprobe` both: container, codec `prores`, profile 4444, pix_fmt, color primaries / transfer / matrix (bt709), color range, frame count and frame rate vs. the film's FPS, duration, the audio stream (codec, sample rate, channels) when not `--silent`, and no audio with `--silent`. Check the CLI and API outputs match (probe fields, and decoded frame hashes via `ffmpeg -f framemd5`).
3. Decode one frame of the `.mov` and compare it with `studio render --at` PNG at the same time (PSNR/SSIM via ffmpeg filters, or `studio twin diff`). Expect near-lossless. Explain any colour shift (range, matrix) and fix it if it is a real bug.
4. Cancel path: cancel a `render.start` to `.mov` partway; confirm ffmpeg exits and no partial `.mov` remains.
5. **Hardware GPU:** everything so far ran on WARP. Render the same frames without `--warp` (the hardware D3D11 adapter) as PNG and `.mp4`. Report the adapter used, compare against WARP output (exact match or PSNR) and timings. If the hardware path fails, find out why and report it; fix only if small and clearly a studio bug.
6. Add an automated test that renders a tiny `.mov` and ffprobes it, at the lowest sensible layer (skip with a clear message only when ffmpeg/ffprobe are missing from PATH).

Report the actual ffprobe fields and comparison numbers.
