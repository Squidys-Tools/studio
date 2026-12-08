// bun tools/reference/mascot-frames.ts --inkling <inkling checkout> --out <dir>
// Renders the trailer mascot in inkling's Electron/Chromium, using inkling's real
// MascotPlayer, BotEngine and canvas painters. Scratch build output stays in .scratch.
import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

type Options = {
  readonly inkling: string;
  readonly out: string;
  readonly electron: string;
  readonly keepBuild: boolean;
  readonly frames: number;
  readonly fps: number;
  readonly scale: number;
  readonly notifyAtMs: number;
};

function usage(): never {
  throw new Error(
    "usage: bun tools/reference/mascot-frames.ts --inkling <inkling checkout> --out <dir> [--electron <electron.exe>] [--frames 617] [--fps 24] [--scale 2] [--notify-at-ms 0] [--keep-build]",
  );
}

function parseArgs(): Options {
  const args = process.argv.slice(2);
  let inkling: string | null = null;
  let out: string | null = null;
  let electron: string | null = null;
  let keepBuild = false;
  let frames = 617;
  let fps = 24;
  let scale = 2;
  let notifyAtMs = 0;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]!;
    if (arg === "--inkling") inkling = args[++i] ?? null;
    else if (arg === "--out") out = args[++i] ?? null;
    else if (arg === "--electron") electron = args[++i] ?? null;
    else if (arg === "--frames") frames = Number(args[++i]);
    else if (arg === "--fps") fps = Number(args[++i]);
    else if (arg === "--scale") scale = Number(args[++i]);
    else if (arg === "--notify-at-ms") notifyAtMs = Number(args[++i]);
    else if (arg === "--keep-build") keepBuild = true;
    else usage();
  }
  if (!inkling || !out || !Number.isFinite(frames) || !Number.isFinite(fps) || !Number.isFinite(scale)) usage();
  const root = resolve(inkling);
  const defaultElectron = process.platform === "win32"
    ? join(root, "node_modules", "electron", "dist", "electron.exe")
    : join(root, "node_modules", ".bin", "electron");
  return {
    inkling: root,
    out: resolve(out),
    electron: resolve(electron ?? defaultElectron),
    keepBuild,
    frames,
    fps,
    scale,
    notifyAtMs,
  };
}

const importPath = (path: string) => path.replaceAll("\\", "/").replaceAll("'", "\\'");
const staticImport = (specifier: string) => `'${importPath(specifier)}'`;

function mascotColors(inkling: string): { body: string; notification: string } {
  const path = join(inkling, "packages", "ui", "src", "tokens.stylex.ts");
  const source = readFileSync(path, "utf8");
  const block = source.match(/mascotColor\s*=\s*stylex\.defineConsts\(\{([\s\S]*?)\}\)/);
  const value = (name: string) => block?.[1]?.match(new RegExp(`${name}: "([^"]+)"`))?.[1];
  const body = value("body");
  const notification = value("notification");
  assert.ok(body && notification, `mascotColor entries not found in ${path}`);
  return { body, notification };
}

function entrySource(inkling: string, pagePath: string, config: unknown): string {
  const mascot = join(inkling, "apps", "renderer", "src", "mascot");
  return `import { MascotPlayer } from ${staticImport(join(mascot, "player.ts"))};
import { drawFigure, drawEyes } from ${staticImport(join(mascot, "draw.ts"))};
import { reportPage, runMascotReference } from ${staticImport(pagePath)};

reportPage(() => runMascotReference(
  { MascotPlayer, drawFigure, drawEyes, mascotColor: ${JSON.stringify(mascotColors(inkling))} },
  ${JSON.stringify(config)},
));
`;
}

const preloadJs = `const { contextBridge, ipcRenderer } = require("electron");
contextBridge.exposeInMainWorld("__mascotReference", {
  async writeFile(name, bytes) {
    await ipcRenderer.invoke("mascot-reference-write-start", name);
    const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    const chunkSize = 1024 * 1024;
    for (let offset = 0; offset < data.length; offset += chunkSize) {
      await ipcRenderer.invoke("mascot-reference-write-chunk", name, data.subarray(offset, offset + chunkSize));
    }
    await ipcRenderer.invoke("mascot-reference-write-end", name);
  },
  finish(report) { return ipcRenderer.invoke("mascot-reference-finish", report); },
  fail(message) { return ipcRenderer.invoke("mascot-reference-fail", String(message)); },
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
  setTimeout(() => process.exit(1), 100);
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

  ipcMain.handle("mascot-reference-write-start", (_event, name) => {
    if (!/^[A-Za-z0-9_.-]+\\.png$/.test(String(name))) throw new Error("bad png name " + name);
    const file = path.join(job.out, String(name));
    if (files.has(name)) fs.closeSync(files.get(name));
    files.set(name, fs.openSync(file, "w"));
  });
  ipcMain.handle("mascot-reference-write-chunk", (_event, name, chunk) => {
    const fd = files.get(name);
    if (fd === undefined) throw new Error("png not open " + name);
    const bytes = chunk instanceof Uint8Array ? chunk : new Uint8Array(chunk);
    fs.writeSync(fd, bytes);
  });
  ipcMain.handle("mascot-reference-write-end", (_event, name) => {
    const fd = files.get(name);
    if (fd === undefined) throw new Error("png not open " + name);
    fs.closeSync(fd);
    files.delete(name);
    log("wrote " + name);
  });
  ipcMain.handle("mascot-reference-finish", (_event, report) => {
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
    setTimeout(() => process.exit(0), 100);
  });
  ipcMain.handle("mascot-reference-fail", (_event, message) => fail(message));

  setTimeout(() => fail("watchdog: the mascot reference page never finished"), 240000).unref();
  await win.loadFile(path.join(__dirname, "index.html"));
});
app.on("window-all-closed", () => {});
`;

async function main() {
  const options = parseArgs();
  assert.ok(existsSync(join(options.inkling, "apps", "renderer", "src", "mascot", "player.ts")), `${options.inkling} is not an inkling checkout`);
  assert.ok(existsSync(options.electron), `Electron binary not found: ${options.electron}`);
  mkdirSync(options.out, { recursive: true });

  const repoRoot = resolve(import.meta.dirname, "..", "..");
  const build = join(repoRoot, ".scratch", `mascot-frames-build-${process.pid}`);
  rmSync(build, { recursive: true, force: true });
  mkdirSync(build, { recursive: true });
  const pagePath = join(repoRoot, "tools", "reference", "mascot-frames-page.ts");
  const config = {
    frames: options.frames,
    fps: options.fps,
    scale: options.scale,
    warmMs: 1500,
    searchClickAt: 14.7,
    typingAt: 382 / 24,
    notifyAtMs: options.notifyAtMs,
  };
  writeFileSync(join(build, "entry.ts"), entrySource(options.inkling, pagePath, config));

  const built = await Bun.build({
    entrypoints: [join(build, "entry.ts")],
    outdir: build,
    naming: "page.js",
    target: "browser",
    minify: false,
  });
  assert.ok(built.success, built.logs.join("\n"));
  writeFileSync(join(build, "index.html"), '<!doctype html><meta charset="utf-8"><body><script src="./page.js"></script></body>');
  writeFileSync(join(build, "preload.cjs"), preloadJs);
  writeFileSync(join(build, "main.cjs"), mainJs);

  const job = { out: options.out };
  const child = Bun.spawn(
    [options.electron, join(build, "main.cjs"), JSON.stringify(job), ...(process.platform === "linux" ? ["--no-sandbox"] : [])],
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
    JSON.stringify({ pid: child.pid, electron: basename(options.electron), startedAt: new Date().toISOString() }, null, 2),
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
    throw new Error(`Chromium mascot reference failed: ${failure}`);
  }
  assert.ok(existsSync(join(options.out, "report.json")), "report.json was not written");
  if (!options.keepBuild) rmSync(build, { recursive: true, force: true });
  else console.log(`kept build ${build}`);

  const report = JSON.parse(readFileSync(join(options.out, "report.json"), "utf8"));
  console.log(
    `mascot reference -> ${options.out}: mascot ${report.mascot.unique}/${options.frames} unique, eyes ${report.eyes.unique}/${options.frames} unique, render ${report.renderMs} ms`,
  );
}

await main();
