// bun tools/film-bakeoff/grade.ts <kit-dir>
// Scores every session folder kit.ts made, on resolved numbers rather than how the file
// is written: shots, params, script actions, cues and every frame, each against the
// reference. Ties are tested by moving what a note ties to in both films and comparing
// again. Also tallies each session's `film` calls from the call log. Writes grade.json in
// each session folder and a summary to grades.txt.
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const kit = resolve(process.argv[2] ?? "");
// A copy without a `film-log` folder beside it, so grading is not logged.
mkdirSync(join(kit, ".grader"), { recursive: true });
const exe = join(kit, ".grader", "film.exe");
copyFileSync(join(kit, "bin", "film.exe"), exe);
const run = (...args: string[]) => {
  const p = Bun.spawnSync([exe, ...args]);
  return { code: p.exitCode, out: p.stdout.toString().trim() };
};

type Dump = {
  duration: number;
  params: Record<string, number>;
  shots: { id: string; start: number; end: number }[];
  actions: Record<string, unknown>[];
  cues: { at: number; track: string; note?: string; gain?: number }[];
  frames: { t: number; values: Record<string, number>; titles: { text: string; style: string; opacity: number }[] }[];
};
const dump = (path: string): Dump | string => {
  const r = run("dump", path, "all");
  if (r.code !== 0) return r.out.split("\n")[0];
  return JSON.parse(r.out);
};
const close = (a: number, b: number) => Math.abs(a - b) <= 1e-6 * Math.max(1, Math.abs(a));
const n = (x: number) => +x.toFixed(4);

// Each part of the film, compared; an empty list means it matches.
const compare = (ref: Dump, got: Dump) => {
  const out: Record<string, string[]> = { shots: [], params: [], actions: [], cues: [], frames: [], titles: [] };
  if (!close(ref.duration, got.duration)) out.shots.push(`duration ${got.duration}, want ${ref.duration}`);
  const shot = (s: Dump["shots"][0]) => `${s.id} ${n(s.start)}–${n(s.end)}`;
  const rs = ref.shots.map(shot), gs = got.shots.map(shot);
  for (const s of rs) if (!gs.includes(s)) out.shots.push(`missing ${s}`);
  for (const s of gs) if (!rs.includes(s)) out.shots.push(`extra ${s}`);
  for (const [k, v] of Object.entries(ref.params))
    if (!(k in got.params)) out.params.push(`missing ${k}`);
    else if (!close(v, got.params[k])) out.params.push(`${k} ${got.params[k]}, want ${v}`);
  for (const k of Object.keys(got.params)) if (!(k in ref.params)) out.params.push(`extra ${k}`);
  const act = (a: Record<string, unknown>) =>
    Object.entries(a)
      .filter(([k]) => k !== "id" && k !== "cues")
      .map(([k, v]) => `${k}=${typeof v === "number" ? n(v) : JSON.stringify(v)}`)
      .sort()
      .join(" ");
  const ra = ref.actions.map(act), ga = got.actions.map(act);
  for (const a of ra) { const i = ga.indexOf(a); if (i < 0) out.actions.push(`missing ${a}`); else ga.splice(i, 1); }
  for (const a of ga) out.actions.push(`extra ${a}`);
  const cue = (c: Dump["cues"][0]) => `${c.track}${c.note ? " " + c.note : ""} gain ${c.gain ?? "-"} at ${n(c.at)}`;
  const rc = ref.cues.map(cue), gc = got.cues.map(cue);
  for (const c of rc) { const i = gc.indexOf(c); if (i < 0) out.cues.push(`missing ${c}`); else gc.splice(i, 1); }
  for (const c of gc) out.cues.push(`extra ${c}`);
  const fields: Record<string, { frames: number; worst: number; at: number }> = {};
  let titleFrames = 0, firstTitle = -1;
  const frames = Math.min(ref.frames.length, got.frames.length);
  for (let f = 0; f < frames; f++) {
    const a = ref.frames[f], b = got.frames[f];
    for (const [k, v] of Object.entries(a.values)) {
      const d = b.values[k] - v;
      if (!close(v, b.values[k])) {
        const e = (fields[k] ??= { frames: 0, worst: 0, at: a.t });
        e.frames++;
        if (Math.abs(d) > Math.abs(e.worst)) { e.worst = d; e.at = a.t; }
      }
    }
    const tt = (x: Dump["frames"][0]) => x.titles.map((t) => `${t.text}|${t.style}|${n(t.opacity)}`).join(";");
    if (tt(a) !== tt(b)) { titleFrames++; if (firstTitle < 0) firstTitle = a.t; }
  }
  for (const [k, e] of Object.entries(fields)) out.frames.push(`${k}: ${e.frames} frames, worst ${n(e.worst)} at ${n(e.at)} s`);
  if (titleFrames) out.titles.push(`${titleFrames} frames differ, first at ${n(firstTitle)} s`);
  return out;
};

// What each job's ties are tested by: the op moves something in both films.
const ties: Record<string, { why: string; op: object }[]> = {
  revise: [
    { why: "recall push reads $recallPush (note 2)", op: { set: "params.recallPush.value", value: 120 } },
    { why: "recall start drives typing, Escape, root cue, title fades, room cue (notes 3, 5, 7, 11)", op: { set: "shots.recall.start", value: 15.2 } },
    { why: "recall length drives its title fade-out; describe start drives its room cue (notes 7, 11)", op: { set: "shots.describe.start", value: 17.6 } },
  ],
  author: [
    { why: "close distance reads $closeDistance", op: { set: "params.closeDistance.value", value: 300 } },
    { why: "swell cue follows the push shot", op: { set: "shots.push.start", value: 3.5 } },
    { why: "Enter and ink follow the typing", op: { set: "script.actions.q.at", value: 2 } },
  ],
};

const gradeJob = (dir: string, job: string) => {
  const got = join(dir, `${job}.film.json`);
  const ref = join(kit, "refs", `${job}.film.json`);
  const checked = run("check", got);
  const clean = checked.code === 0;
  const rd = dump(ref), gd = dump(got);
  const parts = typeof gd === "string" || typeof rd === "string" ? { load: [String(gd)] } : compare(rd, gd);
  const exact = Object.values(parts).every((v) => v.length === 0);
  const tied = ties[job].map(({ why, op }) => {
    const [a, b] = [join(kit, ".grader", `ref-${job}.json`), join(kit, ".grader", `got-${job}.json`)];
    copyFileSync(ref, a);
    copyFileSync(got, b);
    const ra = run("apply", a, JSON.stringify(op), "--force");
    const rb = run("apply", b, JSON.stringify(op), "--force");
    if (rb.code !== 0 && !rb.out.startsWith("wrote")) return { why, pass: false, detail: `cannot move it: ${rb.out.split("\n")[0]}` };
    if (ra.code !== 0 && !ra.out.startsWith("wrote")) throw new Error(`reference perturbation failed: ${ra.out}`);
    const [x, y] = [dump(a), dump(b)];
    if (typeof x === "string" || typeof y === "string") return { why, pass: false, detail: String(y) };
    // Only what the move changed counts: parts that already differed are not this tie's fault.
    const moved = compare(x, y);
    const fresh = Object.entries(moved).flatMap(([k, v]) => v.filter((l) => !(parts as Record<string, string[]>)[k]?.includes(l)).map((l) => `${k}: ${l}`));
    return { why, pass: fresh.length === 0, detail: fresh.slice(0, 6).join("; ") };
  });
  return { clean, check: clean ? "ok" : checked.out.split("\n").slice(0, 5), exact, parts, ties: tied };
};

// The call log, split by session folder.
const calls = existsSync(join(kit, "bin", "film-log", "calls.jsonl"))
  ? readFileSync(join(kit, "bin", "film-log", "calls.jsonl"), "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l))
  : [];
const tally = (name: string) => {
  const mine = calls.filter((c) => [c.cwd, ...c.args].some((s: string) => s.toLowerCase().replaceAll("/", "\\").includes(`\\${name.toLowerCase()}`) || s.toLowerCase().endsWith(name.toLowerCase())));
  const by: Record<string, { calls: number; failed: number; outChars: number }> = {};
  const failures: string[] = [];
  for (const c of mine) {
    const cmd = c.args[0] ?? "";
    const e = (by[cmd] ??= { calls: 0, failed: 0, outChars: 0 });
    e.calls++;
    e.outChars += c.out.length;
    if (c.code !== 0) {
      e.failed++;
      failures.push(`${cmd}: ${c.out.split("\n").slice(0, 2).join(" | ").slice(0, 200)}`);
    }
  }
  const span = mine.length ? (mine.at(-1).ms - mine[0].ms) / 60000 : 0;
  return { calls: mine.length, minutes: +span.toFixed(1), by, failures };
};

// Optional session names after the kit grade only those, so sessions still running never
// see a grade.
const only = process.argv.slice(3);
const rows: string[] = [];
for (const name of readdirSync(kit).sort()) {
  const dir = join(kit, name);
  if (!existsSync(join(dir, "variant")) || (only.length && !only.includes(name))) continue;
  const variant = readFileSync(join(dir, "variant"), "utf8").trim();
  const result = { variant, revise: gradeJob(dir, "revise"), author: gradeJob(dir, "author"), film: tally(name) };
  writeFileSync(join(dir, "grade.json"), JSON.stringify(result, null, 2));
  const job = (j: ReturnType<typeof gradeJob>) => {
    const wrong = Object.entries(j.parts).filter(([, v]) => v.length).map(([k, v]) => `${k}×${v.length}`);
    const ties = `${j.ties.filter((t) => t.pass).length}/${j.ties.length} ties`;
    return `${j.clean ? "clean" : "NOT CLEAN"}, ${j.exact ? "exact" : `off: ${wrong.join(" ")}`}, ${ties}`;
  };
  const f = result.film;
  const failed = Object.values(f.by).reduce((s, e) => s + e.failed, 0);
  const chars = Object.values(f.by).reduce((s, e) => s + e.outChars, 0);
  rows.push(`${name} (${variant})`);
  rows.push(`  revise: ${job(result.revise)}`);
  rows.push(`  author: ${job(result.author)}`);
  rows.push(`  film: ${f.calls} calls, ${failed} failed, ${chars} chars out, ${f.minutes} min between first and last call`);
}
const report = rows.join("\n");
writeFileSync(join(kit, "grades.txt"), report + "\n");
console.log(report);
