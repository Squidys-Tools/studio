// bun tools/reference/film-golden.ts <inkling-studio-dir> <out.json>
// Samples inkling's closure-based film (`films/inkling.ts`) with its own `shotAt`, so the
// data-only port in fixtures/film/ can be held to it frame for frame. Frames step by 3, plus
// one frame either side of every shot boundary, plus a second pass with params overridden.
import { writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const [studioDir, out] = process.argv.slice(2);
if (!studioDir || !out) throw new Error("usage: bun film-golden.ts <inkling tools/studio dir> <out.json>");
const root = resolve(studioDir);
const { film } = await import(join(root, "films/inkling.ts"));
const { shotAt, resolveParams, frameCount } = await import(join(root, "src/film/timeline.ts"));
const { FPS } = await import(join(root, "src/film/types.ts"));

const frames = new Set<number>();
for (let f = 0; f < frameCount(film); f += 3) frames.add(f);
for (const shot of film.shots) for (const f of [shot.start * FPS - 1, shot.start * FPS, shot.start * FPS + 1]) {
  const whole = Math.round(f);
  if (whole >= 0 && whole < frameCount(film)) frames.add(whole);
}
const times = [...frames].sort((a, b) => a - b).map((f) => f / FPS);
// Fractional times exercise boundaries and in-shot easing between frames.
times.push(4 - 1e-6, 4 + 1e-6, 19.9 + 1e-6, 25.2 + 1e-6, 33.99);

const sample = (t: number, params: Record<string, number>) => {
  const s = shotAt(film, t, params);
  return {
    t: s.t,
    shot: s.shot,
    camera: s.camera,
    dof: s.dof,
    light: { centre: s.light.centre, sigma: s.light.sigma, edge: s.light.range[0], peak: s.light.range[1] },
    grade: s.grade,
    window: s.window,
    twinTime: s.twinTime,
    titles: s.titles,
  };
};

const overrides = { pushDistance: 400, exposure: 0.9, wideFocal: 28, keySigma: 700, macroDistance: 80 };
const golden = {
  source: "inkling tools/studio films/inkling.ts via shotAt",
  defaults: times.map((t) => sample(t, resolveParams(film))),
  overrides,
  overridden: times.filter((_, i) => i % 4 === 0).map((t) => sample(t, resolveParams(film, overrides))),
  cues: film.cues,
};
writeFileSync(out, JSON.stringify(golden));
console.log(`${golden.defaults.length} + ${golden.overridden.length} samples, ${film.cues.length} cues -> ${out}`);
