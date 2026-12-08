// bun tools/reference/sound-chromium.ts --inkling <inkling tools/studio dir> --out <dir>
// Bounces inkling's real sound engine in inkling's Electron/Chromium. All build scratch is
// under this repo's .scratch; the requested out dir receives float32 WAVs and report.json.
import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

type Options = {
  readonly inkling: string;
  readonly out: string;
  readonly electron: string;
  readonly keepBuild: boolean;
  readonly mode: "trailer" | "fixtures";
};

function usage(): never {
  throw new Error(
    "usage: bun tools/reference/sound-chromium.ts --inkling <inkling tools/studio dir> --out <dir> [--electron <electron.exe>] [--mode trailer|fixtures] [--keep-build]",
  );
}

function parseArgs(): Options {
  const args = process.argv.slice(2);
  let inkling: string | null = null;
  let out: string | null = null;
  let electron: string | null = null;
  let keepBuild = false;
  let mode: "trailer" | "fixtures" = "trailer";
  const positional: string[] = [];
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]!;
    if (arg === "--inkling") inkling = args[++i] ?? null;
    else if (arg === "--out") out = args[++i] ?? null;
    else if (arg === "--electron") electron = args[++i] ?? null;
    else if (arg === "--mode") mode = (args[++i] ?? "trailer") as "trailer" | "fixtures";
    else if (arg === "--keep-build") keepBuild = true;
    else positional.push(arg);
  }
  if (!inkling && positional.length > 0) inkling = positional.shift() ?? null;
  if (!out && positional.length > 0) out = positional.shift() ?? null;
  if (!inkling || !out) usage();
  const inklingRoot = resolve(inkling);
  const repoRoot = resolve(inklingRoot, "..", "..");
  const defaultElectron = join(
    repoRoot,
    "node_modules",
    ".bin",
    process.platform === "win32" ? "electron.exe" : "electron",
  );
  return {
    inkling: inklingRoot,
    out: resolve(out),
    electron: resolve(electron ?? defaultElectron),
    keepBuild,
    mode,
  };
}

const importPath = (path: string) => path.replaceAll("\\", "/").replaceAll("'", "\\'");
const staticImport = (specifier: string) => `'${importPath(specifier)}'`;

function entrySource(inkling: string, pagePath: string, mode: "trailer" | "fixtures"): string {
  const filmPath = join(inkling, "films", "inkling.ts");
  const renderPath = join(inkling, "src", "sound", "stems", "render.ts");
  const paramsPath = join(inkling, "src", "sound", "params.ts");
  const loudnessPath = join(inkling, "src", "sound", "loudness.ts");
  const impulsePath = join(inkling, "src", "sound", "synth", "impulse.ts");
  const mixerPath = join(inkling, "src", "sound", "stems", "mixer.ts");
  const common = `import { film } from ${staticImport(filmPath)};
import { renderAll } from ${staticImport(renderPath)};
import { resolveSoundParams, VOICED_STEMS } from ${staticImport(paramsPath)};
import { measureLoudness } from ${staticImport(loudnessPath)};
`;
  if (mode === "trailer") {
    return `${common}import { reportPage, runTrailerReference } from ${staticImport(pagePath)};

reportPage(() => runTrailerReference({
  film,
  renderAll,
  resolveSoundParams,
  measureLoudness,
  voicedStems: VOICED_STEMS,
}));
`;
  }
  return `${common}import { impulseBuffer } from ${staticImport(impulsePath)};
import { CLIP_CURVE } from ${staticImport(mixerPath)};
import { reportPage, runFixtureReference } from ${staticImport(pagePath)};

reportPage(() => runFixtureReference({
  film,
  renderAll,
  resolveSoundParams,
  measureLoudness,
  voicedStems: VOICED_STEMS,
  impulseBuffer,
  clipCurve: CLIP_CURVE,
}));
`;
}

const preloadJs = `const { contextBridge, ipcRenderer } = require("electron");
contextBridge.exposeInMainWorld("__soundReference", {
  async writeFile(name, bytes) {
    await ipcRenderer.invoke("sound-reference-write-start", name);
    const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    const chunkSize = 1024 * 1024;
    for (let offset = 0; offset < data.length; offset += chunkSize) {
      await ipcRenderer.invoke("sound-reference-write-chunk", name, data.subarray(offset, offset + chunkSize));
    }
    await ipcRenderer.invoke("sound-reference-write-end", name);
  },
  finish(report) { return ipcRenderer.invoke("sound-reference-finish", report); },
  fail(message) { return ipcRenderer.invoke("sound-reference-fail", String(message)); },
});
`;

const mainJs = `const { app, BrowserWindow, ipcMain } = require("electron");
const fs = require("node:fs");
const path = require("node:path");

const job = JSON.parse(process.argv.find((arg) => arg.startsWith("{")) || "{}");
const files = new Map();
let settled = false;

function log(message) {
  fs.mkdirSync(path.join(job.out, "logs"), { recursive: true });
  fs.appendFileSync(path.join(job.out, "logs", "electron.log"), new Date().toISOString() + " " + message + "\\n");
}
function fail(message) {
  if (settled) return;
  settled = true;
  log("FAIL " + message);
  fs.mkdirSync(job.out, { recursive: true });
  fs.writeFileSync(path.join(job.out, "failed.txt"), String(message));
  app.exit(1);
}
process.on("unhandledRejection", (error) => fail(error && error.stack || error));

app.setPath("userData", path.join(job.out, "logs", "electron-userdata"));
app.whenReady().then(async () => {
  fs.mkdirSync(job.out, { recursive: true });
  const win = new BrowserWindow({
    show: false,
    width: 640,
    height: 480,
    webPreferences: {
      preload: path.join(__dirname, "preload.cjs"),
      contextIsolation: true,
      sandbox: false,
      backgroundThrottling: false,
    },
  });
  win.webContents.on("console-message", (event) => {
    if (event.level === "error" || event.level === "warning") log("[page " + event.level + "] " + String(event.message).slice(0, 500));
  });
  win.webContents.on("render-process-gone", (_event, details) => fail("renderer gone " + JSON.stringify(details)));

  ipcMain.handle("sound-reference-write-start", (_event, name) => {
    if (!/^[A-Za-z0-9_.-]+\\.wav$/.test(String(name))) throw new Error("bad wav name " + name);
    const file = path.join(job.out, String(name));
    if (files.has(name)) fs.closeSync(files.get(name));
    files.set(name, fs.openSync(file, "w"));
  });
  ipcMain.handle("sound-reference-write-chunk", (_event, name, chunk) => {
    const fd = files.get(name);
    if (fd === undefined) throw new Error("wav not open " + name);
    const bytes = chunk instanceof Uint8Array ? chunk : new Uint8Array(chunk);
    fs.writeSync(fd, bytes);
  });
  ipcMain.handle("sound-reference-write-end", (_event, name) => {
    const fd = files.get(name);
    if (fd === undefined) throw new Error("wav not open " + name);
    fs.closeSync(fd);
    files.delete(name);
    log("wrote " + name);
  });
  ipcMain.handle("sound-reference-finish", (_event, report) => {
    if (settled) return;
    settled = true;
    for (const fd of files.values()) fs.closeSync(fd);
    files.clear();
    report.versions = {
      electron: process.versions.electron,
      chromium: process.versions.chrome,
      v8: process.versions.v8,
    };
    fs.writeFileSync(path.join(job.out, "report.json"), JSON.stringify(report, null, 2));
    log("finish");
    app.exit(0);
  });
  ipcMain.handle("sound-reference-fail", (_event, message) => fail(message));

  setTimeout(() => fail("watchdog: the sound reference page never finished"), 240000).unref();
  await win.loadFile(path.join(__dirname, "index.html"));
});
app.on("window-all-closed", () => {});
`;

async function main() {
  const options = parseArgs();
  assert.ok(
    existsSync(join(options.inkling, "films", "inkling.ts")),
    `${options.inkling} has no films/inkling.ts`,
  );
  assert.ok(existsSync(options.electron), `Electron binary not found: ${options.electron}`);
  mkdirSync(options.out, { recursive: true });

  const repoRoot = resolve(import.meta.dirname, "..", "..");
  const build = join(repoRoot, ".scratch", `sound-chromium-build-${process.pid}`);
  rmSync(build, { recursive: true, force: true });
  mkdirSync(build, { recursive: true });
  const pagePath = join(repoRoot, "tools", "reference", "sound-chromium-page.ts");
  writeFileSync(join(build, "entry.ts"), entrySource(options.inkling, pagePath, options.mode));

  const built = await Bun.build({
    entrypoints: [join(build, "entry.ts")],
    outdir: build,
    naming: "page.js",
    target: "browser",
    minify: false,
  });
  assert.ok(built.success, built.logs.join("\n"));
  writeFileSync(
    join(build, "index.html"),
    '<!doctype html><meta charset="utf-8"><body><script src="./page.js"></script></body>',
  );
  writeFileSync(join(build, "preload.cjs"), preloadJs);
  writeFileSync(join(build, "main.cjs"), mainJs);

  const job = { out: options.out };
  const child = Bun.spawn(
    [
      options.electron,
      join(build, "main.cjs"),
      JSON.stringify(job),
      ...(process.platform === "linux" ? ["--no-sandbox"] : []),
    ],
    {
      stdin: "ignore",
      stdout: "ignore",
      stderr: "ignore",
      detached: true,
      env: { ...process.env, ELECTRON_RUN_AS_NODE: undefined },
    },
  );
  writeFileSync(
    join(options.out, "chromium-process.json"),
    JSON.stringify(
      { pid: child.pid, electron: basename(options.electron), startedAt: new Date().toISOString() },
      null,
      2,
    ),
  );

  const timeout = setTimeout(() => {
    try {
      process.kill(child.pid);
    } catch {}
  }, 260_000);
  const exitCode = await child.exited;
  clearTimeout(timeout);

  const failedPath = join(options.out, "failed.txt");
  if (exitCode !== 0 || existsSync(failedPath)) {
    const failure = existsSync(failedPath) ? readFileSync(failedPath, "utf8") : `electron exited ${exitCode}`;
    throw new Error(`Chromium reference failed: ${failure}`);
  }
  assert.ok(existsSync(join(options.out, "report.json")), "report.json was not written");
  if (!options.keepBuild) rmSync(build, { recursive: true, force: true });
  else console.log(`kept build ${build}`);

  const report = JSON.parse(readFileSync(join(options.out, "report.json"), "utf8")) as {
    files: string[];
    durationSeconds?: number;
    renderMs?: number;
    loudness?: { integrated: number; truePeak: number; range: number };
  };
  const detail = report.loudness
    ? `, ${report.durationSeconds?.toFixed(3)} s, ${report.loudness.integrated.toFixed(1)} LUFS, ${report.loudness.truePeak.toFixed(1)} dBTP, render ${report.renderMs} ms`
    : "";
  console.log(`chromium reference -> ${options.out}: ${report.files.length} wavs${detail}`);
}

await main();
