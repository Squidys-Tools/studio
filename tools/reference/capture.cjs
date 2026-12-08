// Electron main; one JSON job in argv. `states` is a module like inkling.states.cjs.
//   { mode: "capture", states, url, out, only? }  live app -> reference.png + frozen index.html per state
//   { mode: "chromium", states, out, only? }      frozen index.html -> renders/chromium/<state>.png + regions.json
//   { mode: "sizes", states, out, only? }         device px each image is drawn at -> sizes.json
// Run: electron capture.cjs '<job json>'. Never pass --force-device-scale-factor: on Windows it
// clamps the window to display/scale; the offscreen deviceScaleFactor alone gives DPR 4.
// Progress goes to <out>/logs/<mode>.log; Electron's stdout is unreliable on Windows.
const { app, BrowserWindow, nativeImage } = require("electron");
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const job = JSON.parse(process.argv.find((a) => a.startsWith("{")));
const W = 1440;
const H = 900;
const SCALE = 4;
const states = require(path.resolve(job.states)).filter((s) => !job.only || job.only.includes(s.name));
fs.mkdirSync(path.join(job.out, "logs"), { recursive: true });
const logFile = path.join(job.out, "logs", `${job.mode}.log`);
const log = (m) => fs.appendFileSync(logFile, `${new Date().toISOString()} ${m}\n`);
const delay = (ms) => new Promise((r) => setTimeout(r, ms));

process.on("unhandledRejection", (e) => {
  log(`FATAL ${e && e.stack}`);
  app.exit(1);
});
setTimeout(() => {
  log("FATAL watchdog: 40 minutes");
  app.exit(3);
}, 40 * 60_000).unref();

app.setPath("userData", path.join(job.out, "logs", "electron-userdata"));
app.commandLine.appendSwitch("enable-unsafe-swiftshader");

function makeWindow(partition, live) {
  const win = new BrowserWindow({
    show: false,
    useContentSize: true,
    width: W,
    height: H,
    webPreferences: {
      offscreen: { deviceScaleFactor: SCALE },
      backgroundThrottling: false,
      paintWhenInitiallyHidden: true,
      partition,
      // The live capture needs the FontFace hook in the page's own world; the frozen
      // render gets no preload so Chromium sees exactly what Blitz sees.
      ...(live ? { preload: path.join(__dirname, "preload.cjs"), contextIsolation: false, sandbox: false } : {}),
    },
  });
  win.webContents.on("console-message", (e) => {
    if (e.level === "error" || e.level === "warning") log(`  [page ${e.level}] ${String(e.message).slice(0, 300)}`);
  });
  win.webContents.on("render-process-gone", (_e, d) => log(`  renderer gone ${JSON.stringify(d)}`));
  return win;
}

async function waitFor(win, expr, ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    try {
      if (await win.webContents.executeJavaScript(expr, true)) return true;
    } catch {}
    await delay(250);
  }
  return false;
}

async function capture(win) {
  await win.webContents.capturePage(); // the first offscreen capture can miss raster tiles
  await delay(150);
  const image = await win.webContents.capturePage();
  const { width, height } = image.getSize();
  if (width !== W * SCALE || height !== H * SCALE) throw new Error(`capture ${width}x${height}`);
  return image;
}

async function captureState(state, kit) {
  const dir = path.join(job.out, "states", state.name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(path.join(dir, "assets"), { recursive: true });
  const win = makeWindow(`bakeoff-${state.name}-${Date.now()}`, true);
  const t0 = Date.now();
  await win.loadURL(`${job.url}#${state.hash}`);
  if (!(await waitFor(win, "!!document.querySelector('[data-bench=card]') || !!document.querySelector('main')", 180_000)))
    throw new Error("app never rendered");
  await win.webContents.executeJavaScript(kit, true);
  await win.webContents.executeJavaScript("window.__kit.installStateRules(); window.__kit.quiet(1500, 30000)", true);
  if (state.run) {
    await win.webContents.executeJavaScript(`(async () => { const k = window.__kit; ${state.run} })()`, true);
  }
  // A state may freeze its own clock mid-motion; the page-side quiet loop depends on
  // timers, so such a state settles itself inside `run` and skips this second wait.
  const settle = state.settle === false
    ? [{ skipped: true }, { skipped: true }]
    : await win.webContents.executeJavaScript(
        "(async () => { const a = await window.__kit.quiet(1500, 25000); window.__kit.installStateRules(); const b = await window.__kit.quiet(800, 8000); await document.fonts.ready; return [a, b]; })()",
        true,
      );
  await win.webContents.executeJavaScript("window.__kit.stopMotion(); window.__kit.tagImages(); true", true);
  await delay(800);
  const geometry = await win.webContents.executeJavaScript("({ w: innerWidth, h: innerHeight, dpr: devicePixelRatio, hash: location.hash })", true);
  if (geometry.w !== W || geometry.h !== H || geometry.dpr !== SCALE) throw new Error(`geometry ${JSON.stringify(geometry)}`);
  const reference = await capture(win);
  fs.writeFileSync(path.join(dir, "reference.png"), reference.toPNG());

  const sources = await win.webContents.executeJavaScript("window.__kit.pixelSources()", true);
  const pixels = {};
  for (const s of sources) {
    const file = `assets/${s.id}.png`;
    if (s.dataUrl) {
      fs.writeFileSync(path.join(dir, file), Buffer.from(s.dataUrl.split(",")[1], "base64"));
    } else {
      const x = Math.max(0, Math.round(s.rect.x * SCALE));
      const y = Math.max(0, Math.round(s.rect.y * SCALE));
      const w = Math.min(W * SCALE - x, Math.round(s.rect.width * SCALE));
      const h = Math.min(H * SCALE - y, Math.round(s.rect.height * SCALE));
      fs.writeFileSync(path.join(dir, file), reference.crop({ x, y, width: w, height: h }).toPNG());
    }
    pixels[s.id] = file;
  }
  const frozen = await win.webContents.executeJavaScript(`window.__kit.freeze(${JSON.stringify(pixels)})`, true);
  const missing = [];
  for (const a of frozen.assets) {
    try {
      const b64 = await win.webContents.executeJavaScript(`window.__kit.fetchAsset(${JSON.stringify(a.url)})`, true);
      fs.writeFileSync(path.join(dir, a.file), Buffer.from(b64, "base64"));
    } catch (e) {
      missing.push(a.url);
    }
  }
  fs.writeFileSync(path.join(dir, "index.html"), frozen.html);
  const meta = {
    state: state.name,
    hash: geometry.hash,
    settle,
    pixelSources: sources.map(({ id, tag, rect, dataUrl }) => ({ id, tag, rect, from: dataUrl ? "canvas-buffer" : "reference-crop" })),
    assets: frozen.assets.length,
    missingAssets: missing,
    scrolled: frozen.scrolled,
    topLayer: frozen.topLayer,
    htmlBytes: frozen.html.length,
    cssBytes: frozen.cssBytes,
    ms: Date.now() - t0,
  };
  fs.writeFileSync(path.join(dir, "meta.json"), JSON.stringify(meta, null, 2));
  log(`ok ${state.name} ${meta.ms}ms assets=${meta.assets} missing=${missing.length} px=${sources.length} scrolled=${frozen.scrolled.length} topLayer=${frozen.topLayer}`);
  win.destroy();
}

async function renderChromium(state) {
  const dir = path.join(job.out, "states", state.name);
  const outDir = path.join(job.out, "renders", "chromium");
  fs.mkdirSync(outDir, { recursive: true });
  const win = makeWindow(`bakeoff-render-${state.name}-${Date.now()}`);
  const t0 = Date.now();
  await win.loadURL(pathToFileURL(path.join(dir, "index.html")).href);
  const ready = await waitFor(
    win,
    "document.readyState === 'complete' && document.fonts.status === 'loaded' && [...document.images].every((i) => i.complete && i.naturalWidth > 0)",
    30_000,
  );
  if (!ready) log(`  ${state.name}: images or fonts never all loaded`);
  await win.webContents.executeJavaScript("Promise.all([...document.images].map((i) => i.decode().catch(() => {})))", true);
  await delay(500);
  await capture(win);
  await delay(700);
  const image = await capture(win);
  fs.writeFileSync(path.join(outDir, `${state.name}.png`), image.toPNG());
  // Region map for attributing mismatches: device-px rects by kind, from the reference layout.
  const regions = await win.webContents.executeJavaScript(
    `(() => {
      const S = ${SCALE}, out = [];
      const add = (kind, r) => {
        const x0 = Math.max(0, Math.floor(r.left * S)), y0 = Math.max(0, Math.floor(r.top * S));
        const x1 = Math.min(${W * SCALE}, Math.ceil(r.right * S)), y1 = Math.min(${H * SCALE}, Math.ceil(r.bottom * S));
        if (x1 > x0 && y1 > y0) out.push([kind, x0, y0, x1, y1]);
      };
      for (const el of document.querySelectorAll("img")) add(el.getAttribute("data-kit-px") || /assets\\/px/.test(el.getAttribute("src") || "") ? "canvas" : "image", el.getBoundingClientRect());
      for (const el of document.querySelectorAll("svg")) if (!el.closest("svg svg")) add("svg", el.getBoundingClientRect());
      const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
      const range = document.createRange();
      for (let n = walker.nextNode(); n; n = walker.nextNode()) {
        if (!n.textContent.trim()) continue;
        range.selectNodeContents(n);
        for (const r of range.getClientRects()) add("text", r);
      }
      for (const el of document.querySelectorAll("input, textarea")) add("text", el.getBoundingClientRect());
      return out;
    })()`,
    true,
  );
  fs.writeFileSync(path.join(job.out, "states", state.name, "regions.json"), JSON.stringify(regions));
  log(`ok ${state.name} ${Date.now() - t0}ms regions=${regions.length}`);
  win.destroy();
}

// The device-px size each image asset is drawn at (max over its uses), for pre-sizing.
async function measureSizes(state) {
  const dir = path.join(job.out, "states", state.name);
  const win = makeWindow(`bakeoff-sizes-${state.name}-${Date.now()}`);
  await win.loadURL(pathToFileURL(path.join(dir, "index.html")).href);
  await waitFor(win, "document.readyState === 'complete' && [...document.images].every((i) => i.complete)", 30_000);
  const sizes = await win.webContents.executeJavaScript(
    `(() => {
      const out = {};
      for (const img of document.images) {
        const src = img.getAttribute("src");
        if (!src || !src.startsWith("assets/") || !img.naturalWidth) continue;
        const r = img.getBoundingClientRect();
        if (!r.width || !r.height) continue;
        const s = Math.max(r.width / img.naturalWidth, r.height / img.naturalHeight) * ${SCALE};
        const need = [Math.ceil(img.naturalWidth * s), Math.ceil(img.naturalHeight * s)];
        const prev = out[src];
        if (!prev || need[0] > prev.need[0]) out[src] = { natural: [img.naturalWidth, img.naturalHeight], need };
      }
      return out;
    })()`,
    true,
  );
  fs.writeFileSync(path.join(dir, "sizes.json"), JSON.stringify(sizes, null, 1));
  log(`ok ${state.name} images=${Object.keys(sizes).length}`);
  win.destroy();
}

app.on("window-all-closed", () => {});
app.whenReady().then(async () => {
  log(`start ${job.mode} electron ${process.versions.electron} states=${states.map((s) => s.name).join(",")}`);
  const kit = fs.readFileSync(path.join(__dirname, "page-kit.js"), "utf8");
  let failed = 0;
  for (const state of states) {
    try {
      if (job.mode === "capture") await captureState(state, kit);
      else if (job.mode === "sizes") await measureSizes(state);
      else await renderChromium(state);
    } catch (e) {
      failed++;
      log(`FAIL ${state.name} ${e && e.stack}`);
    }
  }
  log(`done failed=${failed}`);
  app.exit(failed ? 1 : 0);
});
