// Composer page code, run in a blank window after recording. Turns per-frame samples
// into one sprite sheet per element: every frame drawn where the app showed it relative
// to the element's resting box, faded by its on-screen opacity, identical cells shared.
// Evaluated by main.cjs as `(${composeSheet})(input)`.
async function composeSheet(input) {
  const { scale, frames, raws, mode, pad } = input;
  const images = await Promise.all(
    raws.map(async (url) => createImageBitmap(await (await fetch(url)).blob())),
  );
  const shown = frames.filter((f) => f.visible);
  if (shown.length === 0) throw new Error(`${input.name}: never visible while recording`);
  const rest = shown[shown.length - 1].rest;

  // Bounds of the sheet cell in CSS px, relative to the resting border box.
  let x0 = -pad, y0 = -pad, x1 = rest.w + pad, y1 = rest.h + pad;
  if (mode === "canvas") {
    for (const f of shown) {
      x0 = Math.min(x0, f.rect.x - f.rest.x);
      y0 = Math.min(y0, f.rect.y - f.rest.y);
      x1 = Math.max(x1, f.rect.x - f.rest.x + f.rect.w);
      y1 = Math.max(y1, f.rect.y - f.rest.y + f.rect.h);
    }
  }
  const snapDown = (v) => Math.floor(v * scale + 1e-6) / scale;
  const snapUp = (v) => Math.ceil(v * scale - 1e-6) / scale;
  x0 = snapDown(x0);
  y0 = snapDown(y0);
  x1 = snapUp(x1);
  y1 = snapUp(y1);
  const cellW = Math.round((x1 - x0) * scale);
  const cellH = Math.round((y1 - y0) * scale);

  const cell = new OffscreenCanvas(cellW, cellH);
  const ctx = cell.getContext("2d", { willReadFrequently: true });
  ctx.imageSmoothingQuality = "high";
  const cells = [];
  const index = new Map();
  const map = [];
  for (const f of frames) {
    ctx.clearRect(0, 0, cellW, cellH);
    if (f.visible) {
      const image = images[f.raw];
      ctx.globalAlpha = mode === "canvas" ? f.opacity : 1;
      if (mode === "canvas") {
        ctx.drawImage(
          image,
          (f.rect.x - f.rest.x - x0) * scale,
          (f.rect.y - f.rest.y - y0) * scale,
          f.rect.w * scale,
          f.rect.h * scale,
        );
      } else {
        ctx.drawImage(image, (-pad - x0) * scale, (-pad - y0) * scale);
      }
      ctx.globalAlpha = 1;
    }
    const pixels = ctx.getImageData(0, 0, cellW, cellH).data;
    let a = 0x811c9dc5;
    let b = 0x01000193;
    for (let i = 0; i < pixels.length; i++) {
      a = Math.imul(a ^ pixels[i], 0x01000193);
      b = (Math.imul(b, 31) + pixels[i]) | 0;
    }
    const key = `${a >>> 0}:${b >>> 0}`;
    let at = index.get(key);
    if (at === undefined) {
      at = cells.length;
      index.set(key, at);
      cells.push(await createImageBitmap(cell));
    }
    map.push(at);
  }

  const maxCols = Math.max(1, Math.floor(8192 / cellW));
  const cols = Math.min(maxCols, Math.max(1, Math.ceil(Math.sqrt((cells.length * cellH) / cellW))));
  const rows = Math.ceil(cells.length / cols);
  const sheet = new OffscreenCanvas(cols * cellW, rows * cellH);
  const sctx = sheet.getContext("2d");
  cells.forEach((bitmap, i) => sctx.drawImage(bitmap, (i % cols) * cellW, Math.floor(i / cols) * cellH));
  const blob = await sheet.convertToBlob({ type: "image/png" });
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return {
    name: input.name,
    png: btoa(binary),
    cols,
    rows,
    cellW,
    cellH,
    unique: cells.length,
    map,
    bounds: [x0, y0, x1 - x0, y1 - y0],
    rest: [rest.w, rest.h],
  };
}

module.exports = { composeSheet };
