# Sound

The sound core (`crates/sound`) turns a film, resolved params and anchors into deterministic stereo audio at 48 kHz: six pre-fader stems, a convolution reverb return, and a mastered stereo print. It is pure: the same input gives bit-identical samples, with no browser, audio device or wall-clock input.

`render_film_audio(film, params, anchors)` returns a `Mix { sample_rate, left, right, stems, reverb }`; `write_wav(path, &mix)` writes the print as 24-bit PCM. `studio sound <film.json> <out.wav> [--stems <dir>]` renders it and prints duration, integrated loudness and true peak. Sound params use the defaults in `params.rs` underneath film params and overrides, so film files do not need to carry the mixer keys.

## Stems and mixer

Cue voices for `ticks`, `keys` and `ink` are seeded per hit; typing-generated `keys` cues come from the film core's resolved cue list. The continuous beds are `pull` (camera-speed filter sweep), `swell` (slow title opening, plus `root` and `found` voices) and `room`. Stems stay pre-fader in the returned map so a UI can later drive level, pan, mute and solo.

The offline mixer applies level × audibility × pan, taps sends post-fader/post-mute/pre-pan, convolves them with the seeded 5.5 s stereo impulse, low-passes the return at 5.2 kHz, sums dry and wet, then high-passes at 22 Hz, applies the glue compressor, master gain, limiter and clipper. The biquads, convolver normalisation, soft-knee compressor with 6 ms lookahead, waveshaper interpolation and equal-power panning follow the Web Audio processing model in `nodes.rs`; the parallel-browser-node parts of the source are evaluated as the equivalent ordered arithmetic here.

## Measurement

`loudness.rs` implements ITU-R BS.1770-4/R128: analog-prototype K weighting, 400 ms gating blocks with 75% overlap, absolute and relative gates, momentary and short-term windows, loudness range, and the standard 4× 12-tap true-peak interpolator. `measure.rs` provides peak/RMS meters and FFT spectra for stems and master.

## References

`tools/reference/sound-golden.ts` takes an inkling `tools/studio` directory as an argument and writes `fixtures/sound/pure.golden.json`; the Rust tests hold PRNG, oscillator, noise, impulse, automation and WAV output to it. Browser-node behavior has analytic tests instead, because there is no browser-independent TypeScript reference. The full inkling render test checks determinism and the mastering targets of about −16 LUFS integrated, sub −1 dBTP peak and 8–11 LU loudness range.
