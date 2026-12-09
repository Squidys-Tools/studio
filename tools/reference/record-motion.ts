// bun tools/reference/record-motion.ts --config <app.motion.cjs> --film <film.json> --app <build dir | url>
//   --copy <copy/index.html> [--out .scratch/motion] [--electron <electron>] [--film-bin <film>] [--frames N]
//
// Records an app's continuously animated elements (canvas, SVG, CSS or JS motion) while the
// real app plays the film's script under a virtual clock, then writes one deduplicated
// sprite sheet per element into the copy and points the copy's anchor at it with
// data-sprite-* attributes. The app-specific part is the config module; see
// tools/reference/inkling.motion.cjs and "Animated elements" in docs/copy-format.md.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, watch, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { basename, dirname, join, resolve } from "node:path";

type ElementSpec = {
  /** The copy's data-anchor name; also the sheet's file name. */
  readonly name: string;
  /** CSS selector of the element in the live app. */
  readonly selector: string;
  /** canvas: the canvas's own pixels; region: the page pixels over the element's box. */
  readonly mode: "canvas" | "region";
  /** Region mode: CSS px captured around the box. */
  readonly pad?: number;
};

type MotionConfig = {
  readonly start?: string;
  /** Selector that exists once the app has rendered its first real content. */
  readonly ready?: string;
  /** Real ms the app gets for asynchronous startup, clock parked at 0, before the warm-up. */
  readonly bootMs?: number;
  /** Virtual ms the clock runs before film time 0, as the twin capture does. */
  readonly warmMs?: number;
  readonly viewport: { readonly width: number; readonly height: number; readonly scale: number };
  /** App selectors for the film's @anchor targets. */
  readonly targets?: Record<string, string>;
  /** Ids of film actions that only drive the copy and must not reach the app. */
  readonly skip?: readonly string[];
  readonly elements?: readonly ElementSpec[];
};

type Mode = "sprites" | "full-page";

const root = resolve(import.meta.dirname, "..", "..");

function parseArgs() {
  const args = process.argv.slice(2);
  const get = (name: string) => {
    const i = args.indexOf(`--${name}`);
    return i >= 0 ? args[i + 1] : undefined;
  };
  const config = get("config");
  const film = get("film");
  const appArg = get("app");
  const copy = get("copy");
  const modeArg = get("mode") ?? "sprites";
  if (modeArg !== "sprites" && modeArg !== "full-page") throw new Error(`unknown --mode ${modeArg}`);
  const mode = modeArg as Mode;
  if (!config || !film || !appArg || (mode === "sprites" && !copy))
    throw new Error(
      "usage: bun tools/reference/record-motion.ts --config <app.motion.cjs> --film <film.json> --app <build dir | url> [--copy <copy/index.html>] [--mode sprites|full-page] [--out dir] [--electron exe] [--film-bin exe] [--frames N]",
    );
  const exe = process.platform === "win32" ? ".exe" : "";
  return {
    config: resolve(config),
    film: resolve(film),
    app: appArg,
    copy: copy ? resolve(copy) : undefined,
    mode,
    out: resolve(get("out") ?? join(root, ".scratch", mode === "full-page" ? "reference" : "motion")),
    electron: resolve(get("electron") ?? join(root, "node_modules", "electron", "dist", `electron${exe}`)),
    filmBin: resolve(get("film-bin") ?? join(root, "target", "release", `film${exe}`)),
    frames: get("frames") ? Number(get("frames")) : undefined,
  };
}

/** Comma-separated frame map with runs: `7*12` repeats 7 twelve times, `3-9` counts 3..9. */
export function encodeMap(map: readonly number[]): string {
  const parts: string[] = [];
  for (let i = 0; i < map.length; ) {
    let j = i + 1;
    while (j < map.length && map[j] === map[i]) j++;
    if (j - i > 1) {
      parts.push(`${map[i]}*${j - i}`);
      i = j;
      continue;
    }
    // An ascending run stops before a value that starts a repeat, so the repeat stays whole.
    j = i + 1;
    while (j < map.length && map[j] === map[j - 1]! + 1 && map[j + 1] !== map[j]) j++;
    if (j - i >= 3) parts.push(`${map[i]}-${map[j - 1]}`);
    else {
      j = i + 1;
      parts.push(`${map[i]}`);
    }
    i = j;
  }
  return parts.join(",");
}

const num = (v: number) => String(Math.round(v * 10000) / 10000);

function toolCommit() {
  const run = (args: string[]) => spawnSync("git", args, { cwd: root, encoding: "utf8" });
  const head = run(["rev-parse", "HEAD"]);
  if (head.status !== 0) return "unknown";
  const dirty = run(["status", "--porcelain"]);
  return `${head.stdout.trim()}${dirty.status === 0 && dirty.stdout.trim() ? "-dirty" : ""}`;
}


type PngHash = { index: number; width: number; height: number; sha256: string };

// Electron occasionally exits before Bun notices on Windows; the capture report is the
// real completion signal because it is written only after every frame is durable.
function waitForFile(file: string): Promise<void> {
  if (existsSync(file)) return Promise.resolve();
  return new Promise((resolvePromise, reject) => {
    const watcher = watch(dirname(file), (_event, name) => {
      if (name?.toString() !== basename(file) || !existsSync(file)) return;
      watcher.close();
      resolvePromise();
    });
    watcher.on("error", (error) => {
      watcher.close();
      reject(error);
    });
  });
}

export async function hashPngFiles(paths: readonly string[]): Promise<PngHash[]> {
  const count = Math.max(1, Math.min(8, availableParallelism(), paths.length));
  const chunks: Array<Array<{ index: number; path: string }>> = Array.from({ length: count }, () => []);
  paths.forEach((path, index) => chunks[index % count]!.push({ index, path }));
  const parts = await Promise.all(
    chunks
      .filter((jobs) => jobs.length > 0)
      .map(
        (jobs) =>
          new Promise<PngHash[]>((resolvePromise, reject) => {
            const worker = new Worker(new URL("./png-rgba-worker.ts", import.meta.url));
            const timeout = setTimeout(() => {
              void worker.terminate();
              reject(new Error("PNG hashing worker timed out"));
            }, 15 * 60_000);
            worker.onmessage = (event) => {
              clearTimeout(timeout);
              void worker.terminate();
              if (event.data.error) reject(new Error(event.data.error));
              else resolvePromise(event.data.results as PngHash[]);
            };
            worker.onerror = (error) => {
              clearTimeout(timeout);
              void worker.terminate();
              reject(error);
            };
            worker.postMessage({ jobs });
          }),
      ),
  );
  return parts.flat().sort((a, b) => a.index - b.index);
}

/** Rewrites the start tag carrying data-anchor="name" with fresh data-sprite-* attributes. */
export function patchCopy(html: string, name: string, attrs: Record<string, string>): string {
  const tag = new RegExp(`<[a-zA-Z][^>]*\\sdata-anchor="${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}"[^>]*>`, "g");
  const found = html.match(tag);
  assert.ok(found && found.length === 1, `the copy needs exactly one element with data-anchor="${name}"`);
  const old = found[0];
  const cleaned = old.replace(/\sdata-sprite-[a-z]+="[^"]*"/g, "");
  const added = Object.entries(attrs)
    .map(([k, v]) => ` data-sprite-${k}="${v}"`)
    .join("");
  const next = cleaned.replace(/\sdata-anchor="/, `${added} data-anchor="`);
  return html.replace(old, next);
}

async function main() {
  const options = parseArgs();
  const config = require(options.config) as MotionConfig;
  if (options.mode === "sprites" && !config.elements?.length) throw new Error("the config records no elements");
  assert.ok(existsSync(options.electron), `Electron not found: ${options.electron} (pass --electron)`);
  assert.ok(existsSync(options.filmBin), `film binary not found: ${options.filmBin} (cargo build --release, or --film-bin)`);

  const dump = spawnSync(options.filmBin, ["dump", options.film, "all"], { encoding: "utf8", maxBuffer: 1 << 28 });
  assert.equal(dump.status, 0, dump.stderr);
  const resolved = JSON.parse(dump.stdout) as {
    actions: Array<Record<string, unknown> & { id?: string; at: number }>;
    frames: Array<{ values: Record<string, number> }>;
  };
  const skip = new Set(config.skip ?? []);
  const actions = resolved.actions.filter((a) => !(a.id && skip.has(a.id)));
  const fps = 24;
  const lastTwin = Math.max(...resolved.frames.map((f) => f.values.twinTime ?? 0));
  const frames = options.frames ?? Math.floor(lastTwin * fps + 1e-6) + 1;

  rmSync(options.out, { recursive: true, force: true });
  mkdirSync(options.out, { recursive: true });
  const isUrl = /^https?:/.test(options.app);
  const job = {
    out: options.out,
    serve: isUrl ? null : resolve(options.app),
    url: isUrl ? options.app : "index.html",
    start: config.start ?? "",
    ready: config.ready ?? "body",
    bootMs: config.bootMs ?? 0,
    warmMs: config.warmMs ?? 0,
    width: config.viewport.width,
    height: config.viewport.height,
    scale: config.viewport.scale,
    targets: config.targets ?? {},
    mode: options.mode,
    elements: options.mode === "full-page" ? [] : config.elements,
    actions,
    frames,
    fps,
  };
  const jobPath = join(options.out, "job.json");
  writeFileSync(jobPath, JSON.stringify(job, null, 1));

  const started = Date.now();
  const child = spawn(options.electron, [join(import.meta.dirname, "motion", "main.cjs"), jobPath], {
    stdio: "ignore",
    detached: true,
    env: Object.fromEntries(Object.entries(process.env).filter(([k]) => k !== "ELECTRON_RUN_AS_NODE")),
  });
  writeFileSync(join(options.out, "electron.pid"), String(child.pid));
  const timer = setTimeout(() => {
    try {
      process.kill(child.pid!);
    } catch {}
  }, 35 * 60_000);
  const completionFile = join(options.out, options.mode === "full-page" ? "capture.json" : "motion.json");
  const completion = waitForFile(completionFile).then(() => "file" as const);
  const exiting = new Promise<number | null>((done) => child.on("exit", done));
  const first = await Promise.race([exiting.then(() => "exit" as const), completion]);
  let code: number | null = 0;
  if (first === "exit") code = await exiting;
  else {
    const grace = await Promise.race([
      exiting.then((exitCode) => ({ done: true as const, exitCode })),
      new Promise((r) => setTimeout(r, 5_000)).then(() => ({ done: false as const, exitCode: 0 })),
    ]);
    code = grace.exitCode;
    if (!grace.done) {
      try {
        process.kill(child.pid!);
      } catch {}
    }
  }
  clearTimeout(timer);
  const failed = join(options.out, "failed.txt");
  if (code !== 0 || existsSync(failed))
    throw new Error(`recording failed (exit ${code}): ${existsSync(failed) ? readFileSync(failed, "utf8") : "see logs/motion.log"}`);

  if (options.mode === "full-page") {
    const capture = JSON.parse(readFileSync(join(options.out, "capture.json"), "utf8")) as {
      width: number;
      height: number;
      scale: number;
      electron?: string;
      chromium?: string;
      recordMs?: number;
    };
    const width = config.viewport.width * config.viewport.scale;
    const height = config.viewport.height * config.viewport.scale;
    assert.equal(capture.width, width, "capture width");
    assert.equal(capture.height, height, "capture height");
    const files = Array.from({ length: frames }, (_, i) => `${String(i).padStart(5, "0")}.png`);
    const hashes = await hashPngFiles(files.map((file) => join(options.out, file)));
    const manifestFrames = hashes.map((png, i) => {
      const file = files[i]!;
      assert.equal(png.width, width, `${file} width`);
      assert.equal(png.height, height, `${file} height`);
      return {
        index: i,
        time: Number((i / fps).toFixed(9)),
        file,
        sha256RGBA: png.sha256,
      };
    });
    const manifest = {
      version: 1,
      tool: { name: "tools/reference/record-motion.ts", mode: options.mode, version: 1, commit: toolCommit() },
      source: {
        app: isUrl ? options.app : resolve(options.app),
        config: options.config,
        film: options.film,
        start: config.start ?? "",
        ready: config.ready ?? "body",
        bootMs: config.bootMs ?? 0,
        warmMs: config.warmMs ?? 0,
      },
      cssWidth: config.viewport.width,
      cssHeight: config.viewport.height,
      width,
      height,
      scale: config.viewport.scale,
      fps,
      frameCount: frames,
      frames: manifestFrames,
      capture,
    };
    writeFileSync(join(options.out, "manifest.json"), `${JSON.stringify(manifest, null, 1)}\n`);
    console.log(`captured ${frames} full-page frames at ${width}x${height} in ${Math.round((Date.now() - started) / 1000)} s -> ${options.out}`);
    return;
  }

  const report = JSON.parse(readFileSync(join(options.out, "motion.json"), "utf8")) as {
    elements: Array<{ name: string; cols: number; rows: number; unique: number; map: number[]; bounds: number[]; rest: number[] }>;
  };
  assert.ok(options.copy, "sprite recording needs --copy");
  let html = readFileSync(options.copy, "utf8");
  const assets = join(dirname(options.copy), "assets", "motion");
  mkdirSync(assets, { recursive: true });
  for (const sheet of report.elements) {
    copyFileSync(join(options.out, `${sheet.name}.png`), join(assets, `${sheet.name}.png`));
    const [x, y, w, h] = sheet.bounds;
    const attrs: Record<string, string> = {
      sheet: `assets/motion/${sheet.name}.png`,
      cols: String(sheet.cols),
      rows: String(sheet.rows),
      fps: String(fps),
      map: encodeMap(sheet.map),
    };
    if (x !== 0 || y !== 0 || Math.abs(w! - sheet.rest[0]!) > 1e-3 || Math.abs(h! - sheet.rest[1]!) > 1e-3)
      attrs.bounds = [x!, y!, w!, h!].map(num).join(" ");
    html = patchCopy(html, sheet.name, attrs);
    console.log(`${sheet.name}: ${sheet.unique}/${frames} unique frames, ${sheet.cols}x${sheet.rows} sheet, bounds ${sheet.bounds.map(num).join(" ")}`);
  }
  writeFileSync(options.copy, html);
  console.log(`recorded ${frames} frames in ${Math.round((Date.now() - started) / 1000)} s -> ${options.copy}`);
}

if (import.meta.main) await main();
