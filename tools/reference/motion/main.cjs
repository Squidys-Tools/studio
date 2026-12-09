// Electron main of the motion recorder. One argument: the path of a job JSON written by
// record-motion.ts. It serves the app build read-only (or loads its URL), drives it frame
// by frame under the virtual clock with the film's inputs, samples each recorded element,
// composes sprite sheets in a blank window, and writes <out>/<name>.png plus motion.json.
// Progress goes to <out>/logs/motion.log; Electron's stdout is unreliable on Windows.
const { app, BrowserWindow } = require("electron");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const { composeSheet } = require("./compose.js");

const jobPath = process.argv.find((a) => a.endsWith(".json") && fs.existsSync(a));
const job = JSON.parse(fs.readFileSync(jobPath, "utf8"));
fs.mkdirSync(path.join(job.out, "logs"), { recursive: true });
const log = (m) => fs.appendFileSync(path.join(job.out, "logs", "motion.log"), `${new Date().toISOString()} ${m}\n`);
const fail = (m) => {
  log(`FAIL ${m}`);
  fs.writeFileSync(path.join(job.out, "failed.txt"), String(m));
  app.exit(1);
};
process.on("unhandledRejection", (e) => fail(e && e.stack ? e.stack : e));
setTimeout(() => fail("watchdog: 30 minutes"), 30 * 60_000).unref();

app.setPath("userData", path.join(job.out, "logs", "electron-userdata"));
app.commandLine.appendSwitch("enable-unsafe-swiftshader");

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".gif": "image/gif",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
  ".woff": "font/woff",
  ".ttf": "font/ttf",
  ".mp4": "video/mp4",
  ".webm": "video/webm",
  ".wasm": "application/wasm",
};

/** A read-only static server for an app build; resolves to its origin. */
function serve(root) {
  const base = path.resolve(root);
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, "http://localhost");
    let rel = decodeURIComponent(url.pathname);
    if (rel.endsWith("/")) rel += "index.html";
    const file = path.resolve(base, `.${path.posix.normalize(rel)}`);
    if (!file.startsWith(base) || !fs.existsSync(file) || !fs.statSync(file).isFile()) {
      res.statusCode = 404;
      return res.end("not in the build");
    }
    res.setHeader("content-type", MIME[path.extname(file).toLowerCase()] ?? "application/octet-stream");
    res.end(fs.readFileSync(file));
  });
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () => resolve({ server, origin: `http://127.0.0.1:${server.address().port}/` })),
  );
}

async function record() {
  const serving = job.serve ? await serve(job.serve) : null;
  const url = new URL(job.url ?? "index.html", serving?.origin ?? undefined);
  url.hash = job.start ?? "";
  const scale = job.scale;
  const win = new BrowserWindow({
    show: false,
    useContentSize: true,
    width: job.width,
    height: job.height,
    webPreferences: {
      offscreen: { deviceScaleFactor: scale },
      backgroundThrottling: false,
      paintWhenInitiallyHidden: true,
      partition: `motion-${process.pid}`,
      preload: path.join(__dirname, "preload.cjs"),
      contextIsolation: false,
      sandbox: false,
      additionalArguments: [`--motion-job=${path.resolve(jobPath)}`],
    },
  });
  win.webContents.on("console-message", (e) => {
    if (e.level === "error" || e.level === "warning") log(`[page ${e.level}] ${String(e.message).slice(0, 400)}`);
  });
  win.webContents.on("render-process-gone", (_e, d) => fail(`renderer gone ${JSON.stringify(d)}`));
  log(`load ${url.href}`);
  await win.loadURL(url.href);
  const deadline = Date.now() + 120_000;
  while (!(await win.webContents.executeJavaScript("!!window.__motion", true).catch(() => false))) {
    if (Date.now() > deadline) throw new Error("window.__motion never appeared");
    await new Promise((r) => setTimeout(r, 50));
  }
  await win.webContents.executeJavaScript("window.__motion.ready", true);
  const geometry = await win.webContents.executeJavaScript("({ w: innerWidth, h: innerHeight, dpr: devicePixelRatio })", true);
  if (geometry.w !== job.width || geometry.h !== job.height || geometry.dpr !== scale)
    throw new Error(`page geometry ${JSON.stringify(geometry)}, want ${job.width}x${job.height}@${scale}`);
  log(`ready ${JSON.stringify(geometry)}`);

  const fullPage = job.mode === "full-page";
  const tracks = fullPage ? [] : job.elements.map((spec) => ({ spec, frames: [], raws: [], rawIndex: new Map() }));
  const deviceWidth = job.width * scale;
  const deviceHeight = job.height * scale;
  const t0 = Date.now();
  for (let i = 0; i < job.frames; i++) {
    const samples = await win.webContents.executeJavaScript(`window.__motion.seek(${i / job.fps})`, true);
    if (i === 0) await win.webContents.capturePage(); // the first offscreen capture can miss raster tiles
    if (fullPage) {
      const image = await win.webContents.capturePage();
      const size = image.getSize();
      if (size.width !== deviceWidth || size.height !== deviceHeight)
        throw new Error(`frame ${i} is ${size.width}x${size.height}, want ${deviceWidth}x${deviceHeight}`);
      fs.writeFileSync(path.join(job.out, `${String(i).padStart(5, "0")}.png`), image.toPNG());
    } else {
      for (const [k, track] of tracks.entries()) {
        const s = samples[k];
        const frame = { visible: s.visible };
        if (s.visible) {
          let image = s.image;
          if (track.spec.mode === "region") {
            const pad = track.spec.pad ?? 0;
            const rect = { x: s.rest.x - pad, y: s.rest.y - pad, width: s.rest.w + 2 * pad, height: s.rest.h + 2 * pad };
            const shot = await win.webContents.capturePage({
              x: Math.floor(rect.x),
              y: Math.floor(rect.y),
              width: Math.ceil(rect.x + rect.width) - Math.floor(rect.x),
              height: Math.ceil(rect.y + rect.height) - Math.floor(rect.y),
            });
            image = shot.toDataURL();
          }
          let raw = track.rawIndex.get(image);
          if (raw === undefined) {
            raw = track.raws.length;
            track.raws.push(image);
            track.rawIndex.set(image, raw);
          }
          Object.assign(frame, { rect: s.rect, rest: s.rest, opacity: s.opacity, raw });
        }
        track.frames.push(frame);
      }
    }
    if (i % 48 === 0) log(`frame ${i}/${job.frames} ${Date.now() - t0}ms`);
  }
  win.destroy();
  if (serving) {
    serving.server.closeAllConnections?.();
    serving.server.close();
  }

  if (fullPage) {
    const report = {
      frames: job.frames,
      fps: job.fps,
      scale,
      width: deviceWidth,
      height: deviceHeight,
      electron: process.versions.electron,
      chromium: process.versions.chrome,
      recordMs: Date.now() - t0,
    };
    fs.writeFileSync(path.join(job.out, "capture.json"), JSON.stringify(report, null, 1));
    log("done full-page capture");
    app.exit(0);
    return;
  }

  const composer = new BrowserWindow({ show: false, webPreferences: { partition: `motion-compose-${process.pid}` } });
  await composer.loadURL("about:blank");
  const report = { frames: job.frames, fps: job.fps, scale, elements: [] };
  for (const track of tracks) {
    const input = {
      name: track.spec.name,
      mode: track.spec.mode,
      pad: track.spec.pad ?? 0,
      scale,
      frames: track.frames,
      raws: track.raws,
    };
    const sheet = await composer.webContents.executeJavaScript(`(${composeSheet})(${JSON.stringify(input)})`, true);
    fs.writeFileSync(path.join(job.out, `${sheet.name}.png`), Buffer.from(sheet.png, "base64"));
    delete sheet.png;
    sheet.visible = track.frames.map((f) => (f.visible ? 1 : 0));
    report.elements.push(sheet);
    log(`sheet ${sheet.name}: ${sheet.unique}/${job.frames} unique, ${sheet.cols}x${sheet.rows} of ${sheet.cellW}x${sheet.cellH}`);
  }
  report.versions = { electron: process.versions.electron, chromium: process.versions.chrome };
  report.recordMs = Date.now() - t0;
  fs.writeFileSync(path.join(job.out, "motion.json"), JSON.stringify(report, null, 1));
  log("done");
  app.exit(0);
}

app.whenReady().then(() => record().catch((e) => fail(e && e.stack ? e.stack : e)));
app.on("window-all-closed", () => {});
