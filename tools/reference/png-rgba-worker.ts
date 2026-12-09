// Worker half of the manifest hasher: PNG unfiltering is byte-heavy, so record-motion.ts
// spreads frames over a small pool. Input and output are plain structured-clone objects.
import { pngRgba } from "./png-rgba";

self.onmessage = (event) => {
  try {
    const results = [];
    for (const job of event.data.jobs as Array<{ index: number; path: string }>) {
      const png = pngRgba(job.path);
      results.push({ index: job.index, width: png.width, height: png.height, sha256: png.sha256 });
    }
    postMessage({ results });
  } catch (error) {
    postMessage({ error: error instanceof Error ? error.stack || error.message : String(error) });
  }
};
