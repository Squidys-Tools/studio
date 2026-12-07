// bun tools/film-bakeoff/grade.ts <kit-dir>
// Scores every session folder kit.ts made: a task passes when its film checks clean and
// `film diff` finds it the same as the reference on every frame and cue. Task 6 also
// retimes the typing in both films, so a cue copied as a number instead of tied to the
// Enter press fails.
import { copyFileSync, existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const kit = resolve(process.argv[2] ?? "");
const exe = readdirSync(join(kit, "bin")).map((f) => join(kit, "bin", f))[0];
const run = (...args: string[]) => {
  const p = Bun.spawnSync([exe, ...args]);
  return { code: p.exitCode, out: p.stdout.toString().trim() };
};

const grade = (dir: string, n: number): string => {
  const got = join(dir, `task${n}.film.json`);
  const ref = join(kit, "refs", `task${n}.film.json`);
  const checked = run("check", got);
  if (checked.code !== 0) return `check: ${checked.out.split("\n")[0]}`;
  const diff = run("diff", ref, got);
  if (diff.code !== 0) return `differs: ${diff.out.split("\n").slice(0, 2).join(" | ")}`;
  if (n === 6) {
    const retime = '{"set":"script.actions.query.at","value":15}';
    const [a, b] = [join(kit, ".ref6.json"), join(kit, ".got6.json")];
    copyFileSync(ref, a);
    copyFileSync(got, b);
    run("apply", a, retime, "--force");
    run("apply", b, retime, "--force");
    const moved = run("diff", a, b);
    if (moved.code !== 0) return `not tied to Enter: ${moved.out.split("\n")[0]}`;
  }
  return "pass";
};

const rows: string[] = [];
for (const name of readdirSync(kit).sort()) {
  const dir = join(kit, name);
  if (!existsSync(join(dir, "variant"))) continue;
  const variant = readFileSync(join(dir, "variant"), "utf8").trim();
  const results = Array.from({ length: 8 }, (_, i) => grade(dir, i + 1));
  const passed = results.filter((r) => r === "pass").length;
  rows.push(`${name} (${variant}): ${passed}/8`);
  results.forEach((r, i) => r !== "pass" && rows.push(`  task ${i + 1}: ${r}`));
}
const report = rows.join("\n");
writeFileSync(join(kit, "grades.txt"), report + "\n");
console.log(report);
