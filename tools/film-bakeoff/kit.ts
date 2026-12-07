// bun tools/film-bakeoff/kit.ts <film-binary> <out-dir> <variant:session>...
// Lays out a bake-off of film editing surfaces: reference answers for the eight tasks in
// tasks.md, and one folder per session holding the task files and that variant's guide.
// Variants: a (verb CLI), b (JSON ops), c (edit the file directly). grade.ts scores it.
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

const [bin, outArg, ...sessions] = process.argv.slice(2);
if (!bin || !outArg || sessions.length === 0)
  throw new Error("usage: bun kit.ts <film-binary> <out-dir> <variant:session>...");
const here = import.meta.dir;
const out = resolve(outArg);
const fixture = readFileSync(join(here, "../../fixtures/film/inkling.film.json"), "utf8");
const film = () => JSON.parse(fixture);

// The reference answer to each task, as an edit of the fixture.
const refs: Record<number, (f: any) => void> = {
  1: (f) => {
    f.params.pushDistance.value = 300;
    f.params.pushDistance.min = 150;
  },
  2: (f) => {
    f.poses.hero["camera.target"] = [420, 260];
    f.poses.hero["light.centre"] = [420, 260];
    f.poses.hero["light.peak"] = 1.2;
  },
  3: (f) => {
    const at = f.shots.findIndex((s: any) => s.id === "black");
    f.shots.splice(at, 0, { id: "linger", start: 23, pose: "hero", set: { "dof.blur": 0.02 } });
  },
  4: (f) => {
    const s = f.shots.find((s: any) => s.id === "capture");
    s.start = 10;
    s.move.k = "inOutCubic(min(local / 2, 1))";
  },
  5: (f) => {
    for (let i = 0; i < 7; i++) f.cues.push({ at: Math.round((18.1 + 0.7 * i) * 10) / 10, track: "ticks", gain: 0.55 });
  },
  6: (f) => {
    const key = f.script.actions.find((a: any) => a.do === "key" && a.key === "Enter");
    key.id = "enter";
    f.cues.find((c: any) => c.note === "found").at = "script.enter.at + 0.3";
  },
  7: (f) => {
    f.shots.find((s: any) => s.id === "black").titles.push({ text: "Available now", opacity: "ramp(t, 31, 32)", style: "url" });
  },
  8: () => {},
};

// Task 8 starts broken three ways: a misspelt param, a misspelt pose, and a cycle.
const broken = () => {
  const f = film();
  f.poses.hero["camera.distance"] = "$pushDistnce";
  f.shots.find((s: any) => s.id === "describe").move.from = "captur";
  f.base["window.lift"] = "dof.focusDistance / 20";
  return f;
};

const write = (path: string, f: any) => writeFileSync(path, JSON.stringify(f, null, 2) + "\n");
mkdirSync(join(out, "refs"), { recursive: true });
mkdirSync(join(out, "bin"), { recursive: true });
const exe = join(out, "bin", basename(bin));
copyFileSync(bin, exe);
for (const [n, edit] of Object.entries(refs)) {
  const f = film();
  edit(f);
  write(join(out, "refs", `task${n}.film.json`), f);
}
const guide = readFileSync(join(here, "guide.md"), "utf8");
const tasks = readFileSync(join(here, "tasks.md"), "utf8");
for (const s of sessions) {
  const [variant, name] = s.split(":");
  if (!["a", "b", "c"].includes(variant) || !name) throw new Error(`bad session ${s}; want a|b|c:name`);
  const dir = join(out, name);
  mkdirSync(dir, { recursive: true });
  for (let n = 1; n <= 8; n++) write(join(dir, `task${n}.film.json`), n === 8 ? broken() : film());
  const edit = readFileSync(join(here, `edit-${variant}.md`), "utf8");
  writeFileSync(join(dir, "GUIDE.md"), `${guide.replace("`film` reads", `\`film\` (\`${exe}\`) reads`)}\n${edit}`);
  writeFileSync(join(dir, "TASKS.md"), tasks);
  writeFileSync(join(dir, "variant"), variant);
}
console.log(`kit in ${out}: refs, bin, ${sessions.length} sessions`);
