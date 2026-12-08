// Browser half of mascot-frames.ts. It drives inkling's real MascotPlayer through the
// same virtual-frame rules as the twin capture, then paints with its real canvas routines.


type BotFrame = {
  readonly bodyPath: string;
  readonly eyes: readonly unknown[];
};

type PlayerLike = {
  attach(
    paint: (frame: BotFrame) => void,
    options?: { live?: boolean },
  ): { setVisible(visible: boolean): void; detach(): void };
  setPose(pose: { state: "inkling-drift" | "notify"; expression: "neutre" }): void;
  readonly current: BotFrame;
};

type PlayerConstructor = new (
  env: {
    reducedMotion(): boolean;
    hidden(): boolean;
    requestFrame(callback: (ms: number) => void): number;
    cancelFrame(handle: number): void;
    subscribe(listener: () => void): () => void;
  },
  pose: { state: "inkling-drift"; expression: "neutre" },
) => PlayerLike;

type MascotModules = {
  readonly MascotPlayer: PlayerConstructor;
  readonly drawFigure: (
    ctx: CanvasRenderingContext2D,
    layer: OffscreenCanvas,
    frame: BotFrame,
    paint: { ink: string; paper: null; notification: string },
  ) => void;
  readonly drawEyes: (ctx: CanvasRenderingContext2D, frame: BotFrame, ink: string) => void;
  readonly mascotColor: { readonly body: string; readonly notification: string };
};

type Bridge = {
  writeFile(name: string, bytes: Uint8Array): Promise<void>;
  finish(report: unknown): Promise<void>;
  fail(message: string): Promise<void>;
};

declare global {
  interface Window {
    __mascotReference?: Bridge;
  }
}

export type MascotReferenceConfig = {
  readonly frames: number;
  readonly fps: number;
  readonly scale: number;
  readonly warmMs: number;
  readonly searchClickAt: number;
  readonly typingAt: number;
  readonly notifyAtMs: number;
};

const bridge = () => {
  const api = window.__mascotReference;
  if (!api) throw new Error("the mascot reference preload bridge is missing");
  return api;
};

/** The rAF part of inkling's virtual clock: grid frames before each target, then the final batch. */
function virtualRaf() {
  const frameMs = 1000 / 60;
  let now = 0;
  let nextId = 1;
  let nextFrameN = 1;
  const callbacks = new Map<number, { callback: (ms: number) => void; at: number }>();
  const frameTime = (n: number) => n * frameMs;
  const fire = (timestamp: number) => {
    const ids = [...callbacks.keys()];
    for (const id of ids) {
      const entry = callbacks.get(id);
      if (!entry || entry.at >= timestamp) continue;
      callbacks.delete(id);
      entry.callback(timestamp);
    }
  };
  return {
    now: () => now,
    request(callback: (ms: number) => void) {
      const id = nextId++;
      callbacks.set(id, { callback, at: now });
      return id;
    },
    cancel(id: number) {
      callbacks.delete(id);
    },
    advanceTo(target: number) {
      for (;;) {
        while (frameTime(nextFrameN) < now) nextFrameN++;
        const ft = frameTime(nextFrameN);
        if (callbacks.size > 0 && ft < target) {
          now = Math.max(now, ft);
          nextFrameN++;
          fire(ft);
          continue;
        }
        now = target;
        if (callbacks.size > 0) fire(target);
        return;
      }
    },
  };
}

function bytesKey(data: Uint8ClampedArray): string {
  let a = 0x811c9dc5;
  let b = 0x01000193;
  for (let i = 0; i < data.length; i++) {
    a = Math.imul(a ^ data[i]!, 0x01000193);
    b = (Math.imul(b, 31) + data[i]!) | 0;
  }
  return `${data.length}:${a >>> 0}:${b >>> 0}`;
}

type Recorded = {
  readonly canvas: HTMLCanvasElement;
  readonly key: string;
  readonly eyes: boolean;
};

function makeCanvas(width: number, height: number) {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  return canvas;
}

function cubic(x1: number, y1: number, x2: number, y2: number, x: number): number {
  const sample = (t: number) => {
    const u = 1 - t;
    return 3 * u * t * (u * x1 + t * x2) + t * t * t;
  };
  const sampleY = (t: number) => {
    const u = 1 - t;
    return 3 * u * t * (u * y1 + t * y2) + t * t * t;
  };
  let lo = 0, hi = 1;
  for (let i = 0; i < 30; i++) {
    const mid = (lo + hi) / 2;
    if (sample(mid) < x) lo = mid; else hi = mid;
  }
  return sampleY((lo + hi) / 2);
}

function easeInOut(x: number): number {
  return cubic(0.42, 0, 0.58, 1, Math.min(1, Math.max(0, x)));
}

/** CSS translateY for the search eyes' 0.9 s ease-in-out bob, in CSS px. */
function bobOffset(atSeconds: number, typingAt: number): number {
  if (atSeconds < typingAt) return 0;
  const p = (((atSeconds - typingAt) % 0.9) + 0.9) % 0.9 / 0.9;
  return p < 0.5 ? -1.5 * easeInOut(p * 2) : -1.5 * (1 - easeInOut((p - 0.5) * 2));
}

function enterOpacity(atSeconds: number, clickAt: number): number {
  const p = (atSeconds - clickAt - 0.06) / 0.3;
  return p <= 0 ? 0 : p >= 1 ? 1 : cubic(0.2, 0, 0, 1, p);
}

function drawRecorded(
  frame: BotFrame,
  width: number,
  height: number,
  eyes: boolean,
  modules: MascotModules,
  offsetY = 0,
  transparent = false,
  opacity = 1,
): Recorded {
  const canvas = makeCanvas(width, height);
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  if (!ctx) throw new Error("no 2d canvas context");
  if (!transparent) {
    if (eyes) {
      const raw = makeCanvas(width, height);
      const rawCtx = raw.getContext("2d");
      if (!rawCtx) throw new Error("no raw eyes canvas context");
      modules.drawEyes(rawCtx, frame, modules.mascotColor.body);
      ctx.globalAlpha = opacity;
      ctx.drawImage(raw, 0, offsetY);
      ctx.globalAlpha = 1;
    } else {
      const layer = new OffscreenCanvas(width, height);
      modules.drawFigure(ctx, layer, frame, {
        ink: modules.mascotColor.body,
        paper: null,
        notification: modules.mascotColor.notification,
      });
    }
  }
  const pixels = ctx.getImageData(0, 0, width, height).data;
  return { canvas, key: bytesKey(pixels), eyes };
}

function sheetAndMap(recorded: readonly Recorded[], cellW: number, cellH: number, cols: number) {
  const unique = new Map<string, number>();
  const cells: Recorded[] = [];
  const map: number[] = [];
  for (const frame of recorded) {
    let index = unique.get(frame.key);
    if (index === undefined) {
      index = cells.length;
      unique.set(frame.key, index);
      cells.push(frame);
    }
    map.push(index);
  }
  const rows = Math.ceil(cells.length / cols);
  const sheet = makeCanvas(cols * cellW, rows * cellH);
  const ctx = sheet.getContext("2d");
  if (!ctx) throw new Error("no sheet canvas context");
  cells.forEach((frame, index) => {
    ctx.drawImage(frame.canvas, (index % cols) * cellW, Math.floor(index / cols) * cellH);
  });
  return { sheet, map, unique: cells.length, rows };
}

async function pngBytes(canvas: HTMLCanvasElement): Promise<Uint8Array> {
  const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png"));
  if (!blob) throw new Error("canvas PNG encoding failed");
  return new Uint8Array(await blob.arrayBuffer());
}

function firstPngBytes(canvas: HTMLCanvasElement): Promise<Uint8Array> {
  return pngBytes(canvas);
}

export async function runMascotReference(
  modules: MascotModules,
  config: MascotReferenceConfig,
): Promise<void> {
  const started = performance.now();
  const raf = virtualRaf();
  const player = new modules.MascotPlayer(
    {
      reducedMotion: () => false,
      hidden: () => false,
      requestFrame: (callback) => raf.request(callback),
      cancelFrame: (handle) => raf.cancel(handle),
      subscribe: () => () => {},
    },
    { state: "inkling-drift", expression: "neutre" },
  );

  // The sidebar canvas is on screen before the twin's warm-up clock starts. The seeded
  // library already has a processing job, so its first mood is notify rather than drift.
  const figure = player.attach(() => {});
  figure.setVisible(true);
  if (config.notifyAtMs === 0) player.setPose({ state: "notify", expression: "neutre" });
  const eyes = player.attach(() => {}, { live: true });

  const mascotW = Math.round(40 * config.scale);
  const mascotH = Math.round(40 * config.scale);
  const eyesW = Math.round(22 * config.scale);
  const eyesH = Math.round(((22 * 80) / 78) * config.scale);
  const mascotFrames: Recorded[] = [];
  const eyeFrames: Recorded[] = [];
  const clockDebug: Array<Record<string, number>> = [];
  let eyesVisible = false;

  // The eyes canvas is transparent in the first capture after the click. Its
  // IntersectionObserver then runs while the virtual clock is still parked at
  // that frame time, so the shared clock rearms from there for the next frame.
  let eyesBlankIndex = -1;
  for (let index = 0; index < config.frames; index++) {
    const filmAt = index / config.fps;
    const target = config.warmMs + filmAt * 1000;
    raf.advanceTo(target);
    if (!eyesVisible && filmAt >= config.searchClickAt) {
      eyes.setVisible(true);
      eyesVisible = true;
      eyesBlankIndex = index;
    }
    if (config.notifyAtMs > 0 && config.notifyAtMs <= target && filmAt === 0) {
      player.setPose({ state: "notify", expression: "neutre" });
    }
    const frame = player.current;
    mascotFrames.push(drawRecorded(frame, mascotW, mascotH, false, modules));
    const bob = bobOffset(filmAt, config.typingAt) * config.scale;
    eyeFrames.push(drawRecorded(frame, eyesW, eyesH, true, modules, bob, !eyesVisible || index === eyesBlankIndex, enterOpacity(filmAt, config.searchClickAt)));
    if (index < 8 || (index >= 55 && index <= 65) || (index >= 350 && index <= 358)) {
      clockDebug.push({
        index,
        target,
        firstPathNumber: Number(frame.bodyPath.match(/-?\d+(?:\.\d+)?/)?.[0] ?? "0"),
        eyeCount: frame.eyes.length,
        eyesVisible: eyesVisible ? 1 : 0,
      });
    }
  }

  const mascot = sheetAndMap(mascotFrames, mascotW, mascotH, 16);
  const eyesSheet = sheetAndMap(eyeFrames, eyesW, eyesH, 16);
  const api = bridge();
  await api.writeFile("mascot-atlas.png", await pngBytes(mascot.sheet));
  await api.writeFile("search-eyes-atlas.png", await pngBytes(eyesSheet.sheet));
  await api.writeFile("mascot-first.png", await firstPngBytes(mascotFrames[0]!.canvas));
  await api.writeFile("search-eyes-first.png", await firstPngBytes(eyeFrames[0]!.canvas));

  await api.finish({
    frames: config.frames,
    fps: config.fps,
    scale: config.scale,
    renderMs: Math.round(performance.now() - started),
    mascot: {
      file: "mascot-atlas.png",
      cellWidth: mascotW,
      cellHeight: mascotH,
      cols: 16,
      rows: mascot.rows,
      unique: mascot.unique,
      map: mascot.map,
    },
    eyes: {
      file: "search-eyes-atlas.png",
      cellWidth: eyesW,
      cellHeight: eyesH,
      cols: 16,
      rows: eyesSheet.rows,
      unique: eyesSheet.unique,
      map: eyesSheet.map,
    },
    debug: clockDebug,
  });
}

export function reportPage(run: () => Promise<void>): void {
  run().catch(async (error: unknown) => {
    const message = error instanceof Error ? error.stack ?? error.message : String(error);
    await bridge().fail(message);
  });
}
