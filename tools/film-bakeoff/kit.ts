// bun tools/film-bakeoff/kit.ts <film-binary> <out-dir> <variant:session>...
// Lays out a bake-off of film editing surfaces on two long jobs: revising the inkling
// trailer through eleven dependent notes (notes.md), and authoring a teaser from a
// skeleton (spec.md). Writes the reference answers to refs/, the binary to bin/ with call
// logging on, and one folder per session. grade.ts scores it.
// Variants: a (verbs with shift, cue series, filters and batches), b (JSON ops),
// c (edit the file with your own tools; `check` reports what changed).
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

const [bin, outArg, ...sessions] = process.argv.slice(2);
if (!bin || !outArg || sessions.length === 0)
  throw new Error("usage: bun kit.ts <film-binary> <out-dir> <variant:session>...");
const here = import.meta.dir;
const out = resolve(outArg);
mkdirSync(join(out, "refs"), { recursive: true });
mkdirSync(join(out, "bin", "film-log"), { recursive: true });
const exe = join(out, "bin", basename(bin));
copyFileSync(bin, exe);

// The reference tool runs without logging, from the source binary.
const film = (...args: string[]) => {
  const p = Bun.spawnSync([resolve(bin), ...args]);
  const text = p.stdout.toString();
  if (p.exitCode !== 0) throw new Error(`film ${args.join(" ")}\n${text}`);
  return text;
};

// revise: the notes, done with the verbs.
const revise = join(out, "refs", "revise.film.json");
copyFileSync(join(here, "../../fixtures/film/inkling.film.json"), revise);
film("fmt", revise);
const start = readFileSync(revise, "utf8");
const steps: string[][] = [
  ["shift", "14.9", "3"],
  ["add", "shot", "recall", "name=Recall", "start=14.9", "pose=capture", "camera.distance=capture.camera.distance - 80", "dof.blur=0.08"],
  ["add", "param", "recallPush", "label=Recall push-in", "value=80", "min=0", "max=200", "step=5", "unit=pt"],
  ["set", "shot:recall", "camera.distance=capture.camera.distance - $recallPush"],
  ["add", "action", "id=harbor", "at=shots.recall.start + 0.5", "do=type", "target=@search-field", "text=harbor", "cps=6"],
  ["add", "action", "at=script.harbor.end + 0.4", "do=key", "key=Escape"],
  ["add", "cue", "track=ticks", "from=15", "to=17.5", "every=0.5", "gain=0.4"],
  ["set", "cues:note=root", "at=shots.recall.start"],
  ["set", "shot:found", "k=outCubic(min(local / 5, 1))"],
  ["set", "shot:black", "k=outCubic(min((t - shots.found.start) / 5, 1))"],
  ["add", "title", "recall", "text=Everything you saved, in one place", "opacity=ramp(local, 0, 1) * (1 - ramp(local, duration - 0.5, duration))", "style=caption"],
  ["set", "action:7", "to=[320, 380]", "duration=1.8"],
  ["set", "cues:track=ticks,gain=0.9", "gain=0.8"],
  ["shift", "17.9", "-0.5"],
  ["rm", "cues:track=ticks,at=17.5"],
  ...["capture", "recall", "describe", "found", "black"].map((s) => ["add", "cue", "track=room", "gain=0.3", `at=shots.${s}.start`]),
];
for (const [cmd, ...rest] of steps) film(cmd, revise, ...rest);

// author: the reference is written by hand; the skeleton keeps its base and one empty shot.
const author = join(out, "refs", "author.film.json");
copyFileSync(join(here, "author-ref.film.json"), author);
film("check", author);
const ref = JSON.parse(readFileSync(author, "utf8"));
const skeleton = join(out, "refs", "author-skeleton.film.json");
writeFileSync(
  skeleton,
  JSON.stringify({ id: ref.id, title: ref.title, duration: ref.duration, base: ref.base, shots: [{ id: "open", start: 0 }] }),
);
film("fmt", skeleton);
film("check", skeleton);

const guide = readFileSync(join(here, "guide.md"), "utf8").replace("`film` reads", `\`film\` (\`${exe}\`) reads`);
for (const s of sessions) {
  const [variant, name] = s.split(":");
  if (!["a", "b", "c"].includes(variant) || !name) throw new Error(`bad session ${s}; want a|b|c:name`);
  const dir = join(out, name);
  mkdirSync(join(dir, ".film"), { recursive: true });
  writeFileSync(join(dir, "revise.film.json"), start);
  copyFileSync(skeleton, join(dir, "author.film.json"));
  // `check` compares against the last clean version; start it at the files as handed over.
  writeFileSync(join(dir, ".film", "revise.film.json"), start);
  copyFileSync(skeleton, join(dir, ".film", "author.film.json"));
  writeFileSync(join(dir, "GUIDE.md"), `${guide}\n${readFileSync(join(here, `edit-${variant}.md`), "utf8")}`);
  writeFileSync(join(dir, "TASKS.md"), readFileSync(join(here, "tasks.md"), "utf8"));
  writeFileSync(join(dir, "NOTES.md"), readFileSync(join(here, "notes.md"), "utf8"));
  writeFileSync(join(dir, "SPEC.md"), readFileSync(join(here, "spec.md"), "utf8"));
  writeFileSync(join(dir, "variant"), variant);
}
console.log(`kit in ${out}: refs, bin, ${sessions.length} sessions`);
