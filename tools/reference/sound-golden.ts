// bun tools/reference/sound-golden.ts <inkling-studio-dir> <out.json>
// Samples inkling's pure sound functions so the Rust port can be held to them numerically.
import { writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const [studioDir, out] = process.argv.slice(2);
if (!studioDir || !out) throw new Error("usage: bun sound-golden.ts <inkling tools/studio dir> <out.json>");
const root = resolve(studioDir);
const prng = await import(join(root, "src/sound/synth/prng.ts"));
const dsp = await import(join(root, "src/sound/synth/dsp.ts"));
const impulse = await import(join(root, "src/sound/synth/impulse.ts"));
const automation = await import(join(root, "src/sound/synth/automation.ts"));
const wav = await import(join(root, "src/sound/wav.ts"));

const list = (x: ArrayLike<number>, n = x.length) => Array.from(x).slice(0, n);
const random = prng.createPrng(12345);
const prngValues = Array.from({ length: 16 }, () => random());
const impulseChannels = [new Float32Array(64), new Float32Array(64)];
impulse.impulseSamples(64, impulseChannels, 11);
const gainTarget = new Float32Array(96);
for (let i = 0; i < gainTarget.length; i++) gainTarget[i] = i < 20 ? 0 : 1;
const follow = automation.followAsymmetric(gainTarget, 0.1, 0.8, 0);
const pcm = new Float32Array([0, 0.25, -0.5, 0.9999999, 1, -1, Number.NaN]);
const encoded = new Uint8Array(wav.encodeWav({
  numberOfChannels: 1,
  sampleRate: 48000,
  length: pcm.length,
  getChannelData: () => pcm,
}));
writeFileSync(out, JSON.stringify({
  prngSeed: 12345,
  prngValues,
  hashSeeds: ["noise:room", "film:tick:0", "inkling:keys:3"].map((text) => [text, prng.hashSeed(text)]),
  saw55: list(dsp.renderSaw(96, 55, 48000), 32),
  triangle55: list(dsp.renderTriangle(96, 55, 48000), 32),
  glide: list(dsp.renderGlide(64, 100, 200, 48000), 32),
  noise: list(dsp.renderNoise(32, 77)),
  impulse64: [list(impulseChannels[0], 32), list(impulseChannels[1], 32)],
  follow: Array.from(follow),
  wavMonoBytes: Array.from(encoded),
}));
console.log(`sound golden -> ${out}`);
