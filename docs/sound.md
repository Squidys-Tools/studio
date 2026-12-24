# Sound

The sound core (`crates/sound`) turns a film, resolved params and anchors into deterministic stereo audio at 48 kHz: six pre-fader stems, a convolution reverb return, and a mastered stereo print. It is pure: the same input gives bit-identical samples, with no browser, audio device or wall-clock input.

`render_film_audio(film, params, anchors)` returns a `Mix { sample_rate, left, right, stems, reverb }`; `write_wav(path, &mix)` writes the print as 24-bit PCM. `render_film_audio_span(film, params, anchors, from, to)` mixes only that part of the film, which is what a video render uses. It synthesises `PREROLL_SECONDS` (the reverb's length plus time for the compressors to settle) before `from` and drops it, and matches the same span of the whole mix to within -120 dBFS. The automation curves still cover the whole film, because the pull bed is scaled by the film's fastest camera move.

`studio sound <film.json> <out.wav> [--stems <dir>]` renders it and prints duration, integrated loudness and true peak. Sound params use the defaults in `params.rs` underneath film params and overrides, so film files do not need to carry the mixer keys.

## Stems and mixer

Cue voices for `ticks`, `keys` and `ink` are seeded per hit; typing-generated `keys` cues come from the film core's resolved cue list. The continuous beds are `pull` (camera-speed filter sweep), `swell` (slow title opening, plus `root` and `found` voices) and `room`. Stems stay pre-fader in the returned map so a UI can later drive level, pan, mute and solo.

The offline mixer applies level × audibility × pan, taps sends post-fader/post-mute/pre-pan, convolves them with the seeded 5.5 s stereo impulse, low-passes the return at 5.2 kHz, sums dry and wet, then high-passes at 22 Hz, applies the glue compressor, master gain, limiter and clipper. The biquads, convolver normalisation, soft-knee compressor with 6 ms lookahead, waveshaper interpolation and equal-power panning follow the Web Audio processing model in `nodes.rs`; the parallel-browser-node parts of the source are evaluated as the equivalent ordered arithmetic here.

## Measurement

`loudness.rs` implements ITU-R BS.1770-4/R128: analog-prototype K weighting, 400 ms gating blocks with 75% overlap, absolute and relative gates, momentary and short-term windows, loudness range, and the standard 4× 12-tap true-peak interpolator. `measure.rs` provides peak/RMS meters and FFT spectra for stems and master.

## References

`tools/reference/sound-golden.ts` takes an inkling `tools/studio` directory as an argument and writes `fixtures/sound/pure.golden.json`; the Rust tests hold PRNG, oscillator, noise, impulse, automation and WAV output to it. The full inkling render test checks determinism and the mastering targets of about -16 LUFS integrated, sub -1 dBTP peak and 8-11 LU loudness range.

## Chromium reference and comparison

`tools/reference/sound-chromium.ts` runs inkling's real TypeScript engine in inkling's Electron/Chromium without writing to the inkling checkout. It copies and bundles a small entry under this worktree's `.scratch/`, renders through `OfflineAudioContext`, and writes float32 WAVs rather than inkling's dithered 24-bit delivery encoder. The verified inkling runtime is Electron 45.5.0, Chromium 156.0.8078.109; fresh reports include these versions.

To bounce the complete trailer reference:

```sh
bun tools/reference/sound-chromium.ts   --inkling /path/to/inkling/tools/studio   --out .scratch/sound-ref-chromium
```

Render the Rust candidate and put the mix beside the stems because directory comparison pairs common file names:

```sh
cargo build --release -p studio
target/release/studio sound fixtures/film/inkling.film.json .scratch/sound-rust/mix.wav   --stems .scratch/sound-rust/stems
mkdir -p .scratch/sound-rust/all
cp .scratch/sound-rust/stems/*.wav .scratch/sound-rust/all/
cp .scratch/sound-rust/mix.wav .scratch/sound-rust/all/mix.wav
```

Then compare either two files or two directories:

```sh
target/release/studio sound compare .scratch/sound-ref-chromium .scratch/sound-rust/all   --json .scratch/sound-compare/report.json
```

`offset` is the integer sample delay found by FFT cross-correlation and removed before measurement. `res RMS` and `res peak` are the absolute level of `reference - candidate`. `null dB` is residual RMS relative to reference RMS: more negative is better, and -60 dB means the error is one thousandth of the reference amplitude. `dLUFS` and `ddBTP` are candidate minus reference. The band rows are octave-band energy deltas, useful for separating a frequency-response mistake from noise-like numerical residue. The window rows show active 100 ms slices with the largest absolute residual, so a localized automation or envelope error can be traced in time. `--json` carries the same data plus per-window values and short-term loudness curves. `--all-windows` prints every 100 ms slice for one file pair.

### Fixture clips

`fixtures/sound/chromium/` contains 1.6 MB of short float32 clips: the glue compressor, the limiter, inkling's convolution impulse, a high-pass/low-pass chain, the clipper waveshaper, and two half-second stem slices. They are generated with:

```sh
bun tools/reference/sound-chromium.ts   --inkling /path/to/inkling/tools/studio   --out .scratch/sound-fixture-ref   --mode fixtures
cp .scratch/sound-fixture-ref/*.wav fixtures/sound/chromium/
```

`crates/sound/tests/chromium_reference.rs` recreates the deterministic probe inputs and holds the Rust implementations to those clips in `cargo test --release`; Electron is needed only when regenerating the references. `crates/sound/examples/render_fixtures.rs` writes the same Rust candidates as float32 WAVs for manual comparison.

### Result for the inkling trailer

Before the correction below, the dry stems already matched to the 24-bit output floor, but the wet return had a broad high-frequency level error and the nonlinear master chain amplified that small input error. After fixing the BiquadFilter `Q` conversion, the complete print nulls to -78.0 dB relative to the reference (-96.1 dBFS residual RMS):

| stem/mix | before null dB | final null dB | final residual RMS dBFS | final residual peak dBFS | dLUFS | ddBTP | worst band |
|---|---:|---:|---:|---:|---:|---:|---|
| ticks | -107.4 | -107.4 | -144.5 | -135.1 | +0.00 | +0.00 | 31.5 Hz +0.0 dB |
| keys | -103.5 | -103.5 | -144.5 | -135.3 | +0.00 | +0.00 | 31.5 Hz -0.0 dB |
| ink | -101.1 | -101.1 | -144.5 | -135.2 | +0.00 | -0.00 | 16 kHz +0.0 dB |
| pull | -119.4 | -119.4 | -144.5 | -135.0 | +0.00 | -0.00 | 16 kHz +0.0 dB |
| swell | -120.3 | -120.3 | -144.5 | -135.0 | +0.00 | +0.00 | 16 kHz +0.0 dB |
| room | -98.1 | -98.1 | -144.5 | -135.0 | +0.00 | +0.00 | 8 kHz +0.0 dB |
| reverb | -35.8 | -93.7 | -138.4 | -120.4 | -0.00 | -0.00 | 125 Hz -0.0 dB |
| mix | -26.2 | -78.0 | -96.1 | -72.4 | -0.00 | -0.00 | 31.5 Hz -0.0 dB |

The dry-stem residual is at the 24-bit WAV quantization floor; their unquantized browser arithmetic matches exactly in the float fixture slices. The remaining wet/master difference is numerical rather than structural: Chromium's partitioned FFT convolver and fdlibm/libm biquad coefficient evaluation round a few final bits differently from Rust. In isolation the convolver null is -95.0 dB and the biquad chain null is -73.5 dB; the limiter is bit-exact, and compressor/waveshaper residuals are below -147/-151 dBFS RMS. At the print's residual level the difference is inaudible under normal monitoring: even the worst residual peak is 72 dB below full scale while the mix itself peaks at about -1.3 dBTP.

The important browser correction was that Web Audio's BiquadFilter `Q` is in decibels. Chromium converts it with `pow(10, Q/20)` before using the linear resonance in the RBJ coefficients. The port had treated the parameter as linear already, which made the 5.2 kHz reverb low-pass slightly too resonant and produced the original -0.8 dB high-band error.
