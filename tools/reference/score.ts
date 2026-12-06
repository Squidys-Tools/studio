// bun tools/reference/score.ts <states-dir> <out-dir>
// Renders every frozen state (<states-dir>/<state>/index.html) with `studio raster` and scores it
// against its reference.png with `studio twin diff`. Prints a markdown table; writes report.json.
import { existsSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [statesDir, outDir] = process.argv.slice(2);
if (!statesDir || !outDir) throw new Error("usage: bun score.ts <states-dir> <out-dir>");
const STUDIO = join(import.meta.dir, "../../target/release/studio.exe");
mkdirSync(outDir, { recursive: true });

const run = (cmd: string[]) => {
  const p = Bun.spawnSync(cmd);
  if (p.exitCode !== 0) throw new Error(`${cmd.join(" ")}: ${p.stderr}`);
  return p.stdout.toString();
};

type Kind = { mismatchPct: number; shareOfMismatch: number };
const report: Record<string, unknown> = {};
const rows = ["| state | mismatch | SSIM | text px | image px | ms |", "|---|---|---|---|---|---|"];
for (const state of readdirSync(statesDir).sort()) {
  const dir = join(statesDir, state);
  if (!existsSync(join(dir, "reference.png"))) continue;
  const png = join(outDir, `${state}.png`);
  const { totalMs } = JSON.parse(run([STUDIO, "raster", join(dir, "index.html"), png, "1440", "900", "4"]));
  const regions = join(dir, "regions.json");
  const s = JSON.parse(run([STUDIO, "twin", "diff", join(dir, "reference.png"), png, join(outDir, `${state}.diff.png`), "4", ...(existsSync(regions) ? ["--regions", regions] : [])]));
  report[state] = { ...s, ms: totalMs };
  const k = (name: string) => (s.byKind ? `${(s.byKind[name] as Kind).mismatchPct.toFixed(1)}%` : "");
  rows.push(`| ${state} | ${s.mismatchPct.toFixed(2)}% | ${s.ssim.toFixed(3)} | ${k("text")} | ${k("image")} | ${totalMs} |`);
}
writeFileSync(join(outDir, "report.json"), JSON.stringify(report, null, 2));
console.log(rows.join("\n"));
