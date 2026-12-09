// Minimal PNG decoder for the capture manifest: enough of the format to recover the exact
// RGBA bytes of the non-interlaced 8-bit PNGs Electron writes, with no native dependency.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";

const SIGNATURE = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

function paeth(a: number, b: number, c: number) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}

export function decodePngRgba(png: Buffer): { width: number; height: number; rgba: Buffer } {
  if (png.length < 8 || !png.subarray(0, 8).equals(SIGNATURE)) throw new Error("not a PNG");
  let pos = 8;
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = 0;
  let interlace = 0;
  const idat: Buffer[] = [];
  while (pos + 8 <= png.length) {
    const length = png.readUInt32BE(pos);
    const type = png.subarray(pos + 4, pos + 8).toString("ascii");
    const data = png.subarray(pos + 8, pos + 8 + length);
    if (data.length !== length || pos + 12 + length > png.length) throw new Error("truncated PNG chunk");
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      bitDepth = data[8]!;
      colorType = data[9]!;
      if (data[10] !== 0 || data[11] !== 0) throw new Error("unsupported PNG compression or filter method");
      interlace = data[12]!;
    } else if (type === "IDAT") idat.push(Buffer.from(data));
    else if (type === "IEND") break;
    pos += 12 + length;
  }
  if (!width || !height) throw new Error("PNG has no IHDR");
  if (bitDepth !== 8) throw new Error(`unsupported PNG bit depth ${bitDepth}`);
  if (interlace !== 0) throw new Error("interlaced PNGs are unsupported");
  const channels = colorType === 6 ? 4 : colorType === 2 ? 3 : colorType === 4 ? 2 : colorType === 0 ? 1 : 0;
  if (!channels) throw new Error(`unsupported PNG color type ${colorType}`);

  const stride = width * channels;
  const inflated = inflateSync(Buffer.concat(idat));
  const expected = (stride + 1) * height;
  if (inflated.length !== expected) throw new Error(`PNG data is ${inflated.length} bytes, want ${expected}`);
  const pixels = Buffer.alloc(stride * height);
  let at = 0;
  for (let y = 0; y < height; y++) {
    const filter = inflated[at++]!;
    const row = pixels.subarray(y * stride, (y + 1) * stride);
    row.set(inflated.subarray(at, at + stride));
    at += stride;
    const prior = y > 0 ? pixels.subarray((y - 1) * stride, y * stride) : null;
    for (let x = 0; x < stride; x++) {
      const left = x >= channels ? row[x - channels]! : 0;
      const up = prior ? prior[x]! : 0;
      const upLeft = prior && x >= channels ? prior[x - channels]! : 0;
      let add = 0;
      if (filter === 1) add = left;
      else if (filter === 2) add = up;
      else if (filter === 3) add = Math.floor((left + up) / 2);
      else if (filter === 4) add = paeth(left, up, upLeft);
      else if (filter !== 0) throw new Error(`unsupported PNG row filter ${filter}`);
      row[x] = (row[x]! + add) & 255;
    }
  }

  if (colorType === 6) return { width, height, rgba: pixels };
  const rgba = Buffer.alloc(width * height * 4);
  for (let i = 0, j = 0; i < pixels.length; i += channels, j += 4) {
    if (colorType === 2) {
      rgba[j] = pixels[i]!;
      rgba[j + 1] = pixels[i + 1]!;
      rgba[j + 2] = pixels[i + 2]!;
      rgba[j + 3] = 255;
    } else if (colorType === 4) {
      rgba[j] = rgba[j + 1] = rgba[j + 2] = pixels[i]!;
      rgba[j + 3] = pixels[i + 1]!;
    } else {
      rgba[j] = rgba[j + 1] = rgba[j + 2] = pixels[i]!;
      rgba[j + 3] = 255;
    }
  }
  return { width, height, rgba };
}

export function pngRgba(path: string) {
  const decoded = decodePngRgba(readFileSync(path));
  return {
    width: decoded.width,
    height: decoded.height,
    sha256: createHash("sha256").update(decoded.rgba).digest("hex"),
  };
}
