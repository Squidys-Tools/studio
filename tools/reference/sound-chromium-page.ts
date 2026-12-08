// Browser half of sound-chromium.ts. The driver bundles a small generated entry that
// imports inkling's real film and sound modules by absolute path, then calls the page
// entry at the bottom. Audio leaves Chromium as IEEE-float WAV through the preload bridge.

type PcmLike = {
  readonly numberOfChannels: number;
  readonly length: number;
  readonly sampleRate: number;
  readonly duration: number;
  getChannelData(channel: number): Float32Array;
};

type Rendered = {
  readonly stems: ReadonlyMap<string, PcmLike>;
  readonly reverb: PcmLike;
  readonly mix: PcmLike;
};

type Bridge = {
  writeFile(name: string, bytes: Uint8Array): Promise<void>;
  finish(report: unknown): Promise<void>;
  fail(message: string): Promise<void>;
};

declare global {
  interface Window {
    __soundReference?: Bridge;
  }
}

const bridge = () => {
  const api = window.__soundReference;
  if (!api) throw new Error("the sound reference preload bridge is missing");
  return api;
};

/** 32-bit IEEE-float little-endian WAV, one frame-interleaved channel set. */
export function encodeFloatWav(pcm: PcmLike): ArrayBuffer {
  const channels = pcm.numberOfChannels;
  const frames = pcm.length;
  const bytesPerSample = 4;
  const dataLength = frames * channels * bytesPerSample;
  const bytes = new ArrayBuffer(12 + 8 + 16 + 8 + dataLength);
  const view = new DataView(bytes);
  const writeAscii = (offset: number, text: string) => {
    for (let i = 0; i < text.length; i++) view.setUint8(offset + i, text.charCodeAt(i));
  };
  writeAscii(0, "RIFF");
  view.setUint32(4, bytes.byteLength - 8, true);
  writeAscii(8, "WAVE");
  writeAscii(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 3, true); // WAVE_FORMAT_IEEE_FLOAT
  view.setUint16(22, channels, true);
  view.setUint32(24, pcm.sampleRate, true);
  view.setUint32(28, pcm.sampleRate * channels * bytesPerSample, true);
  view.setUint16(32, channels * bytesPerSample, true);
  view.setUint16(34, 32, true);
  writeAscii(36, "data");
  view.setUint32(40, dataLength, true);
  const channelData = Array.from({ length: channels }, (_, index) => pcm.getChannelData(index));
  let offset = 44;
  for (let frame = 0; frame < frames; frame++) {
    for (let channel = 0; channel < channels; channel++) {
      view.setFloat32(offset, channelData[channel]![frame]!, true);
      offset += 4;
    }
  }
  return bytes;
}

export async function writePcm(name: string, pcm: PcmLike): Promise<void> {
  await bridge().writeFile(name, new Uint8Array(encodeFloatWav(pcm)));
}

function peakDb(pcm: PcmLike): number {
  let peak = 0;
  for (let channel = 0; channel < pcm.numberOfChannels; channel++) {
    const data = pcm.getChannelData(channel);
    for (let i = 0; i < data.length; i++) peak = Math.max(peak, Math.abs(data[i]!));
  }
  return peak > 0 ? 20 * Math.log10(peak) : Number.NEGATIVE_INFINITY;
}

function rmsDb(pcm: PcmLike): number {
  let sum = 0;
  let count = 0;
  for (let channel = 0; channel < pcm.numberOfChannels; channel++) {
    const data = pcm.getChannelData(channel);
    for (let i = 0; i < data.length; i++) sum += data[i]! * data[i]!;
    count += data.length;
  }
  const rms = count > 0 ? Math.sqrt(sum / count) : 0;
  return rms > 0 ? 20 * Math.log10(rms) : Number.NEGATIVE_INFINITY;
}

type TrailerModules<FilmT> = {
  readonly film: FilmT;
  readonly renderAll: (film: FilmT, params: Record<string, number>) => Promise<Rendered>;
  readonly resolveSoundParams: (film: FilmT) => Record<string, number>;
  readonly measureLoudness: (pcm: PcmLike) => {
    readonly integrated: number;
    readonly momentary: number;
    readonly shortTerm: number;
    readonly truePeak: number;
    readonly range: number;
  };
  readonly voicedStems: readonly string[];
};

/** Bounces inkling's trailer exactly through inkling's OfflineAudioContext render path. */
export async function runTrailerReference<FilmT>(modules: TrailerModules<FilmT>): Promise<void> {
  const started = performance.now();
  const params = modules.resolveSoundParams(modules.film);
  const rendered = await modules.renderAll(modules.film, params);
  const renderMs = Math.round(performance.now() - started);

  const files: string[] = [];
  const write = async (name: string, pcm: PcmLike) => {
    await writePcm(name, pcm);
    files.push(name);
  };
  await write("mix.wav", rendered.mix);
  await write("reverb.wav", rendered.reverb);
  const stems: Record<string, { peakDb: number; rmsDb: number; seconds: number }> = {};
  for (const stem of modules.voicedStems) {
    const pcm = rendered.stems.get(stem);
    if (!pcm) throw new Error(`rendered stem missing: ${stem}`);
    await write(`${stem}.wav`, pcm);
    stems[stem] = { peakDb: peakDb(pcm), rmsDb: rmsDb(pcm), seconds: pcm.duration };
  }

  const loudness = modules.measureLoudness(rendered.mix);
  await bridge().finish({
    kind: "trailer",
    files,
    sampleRate: rendered.mix.sampleRate,
    durationSeconds: rendered.mix.duration,
    renderMs,
    loudness: {
      integrated: loudness.integrated,
      momentary: loudness.momentary,
      shortTerm: loudness.shortTerm,
      truePeak: loudness.truePeak,
      range: loudness.range,
    },
    stems,
  });
}

/** Reports page success or failure through the preload bridge. */
export function reportPage(run: () => Promise<void>): void {
  run().then(
    async () => {},
    async (error: unknown) => {
      const message = error instanceof Error ? error.stack ?? error.message : String(error);
      await bridge().fail(message);
    },
  );
}

type FixtureModules<FilmT> = TrailerModules<FilmT> & {
  readonly impulseBuffer: (context: BaseAudioContext) => AudioBuffer;
  readonly clipCurve: Float32Array;
};

function stereoChannels(frames: number, fill: (frame: number) => readonly [number, number]) {
  const left = new Float32Array(frames);
  const right = new Float32Array(frames);
  for (let i = 0; i < frames; i++) {
    const [l, r] = fill(i);
    left[i] = l;
    right[i] = r;
  }
  return [left, right];
}

function intoBuffer(context: BaseAudioContext, channels: Float32Array[]): AudioBuffer {
  const buffer = context.createBuffer(channels.length, channels[0]!.length, context.sampleRate);
  channels.forEach((channel, index) => buffer.getChannelData(index).set(channel));
  return buffer;
}

async function renderNodeChain(
  input: Float32Array[],
  seconds: number,
  connect: (context: OfflineAudioContext, source: AudioBufferSourceNode) => void,
): Promise<AudioBuffer> {
  const sampleRate = 48000;
  const context = new OfflineAudioContext(2, Math.ceil(seconds * sampleRate), sampleRate);
  const source = context.createBufferSource();
  source.buffer = intoBuffer(context, input);
  connect(context, source);
  source.start(0);
  return context.startRendering();
}

function xorshiftNoise(seed: number) {
  let state = seed >>> 0;
  return () => {
    state ^= state << 13;
    state ^= state >>> 17;
    state ^= state << 5;
    return ((state >>> 0) / 4294967296) * 2 - 1;
  };
}

function compressorInput() {
  return stereoChannels(48000, (i) => {
    const t = i / 48000;
    const amp = t < 0.2 ? 0.08 : t < 0.55 ? 1.35 : t < 0.8 ? 0.25 : 0.9;
    return [
      amp * Math.sin(2 * Math.PI * 440 * t),
      0.72 * amp * Math.sin(2 * Math.PI * 330 * t + 0.4),
    ];
  });
}

function limiterInput() {
  return stereoChannels(24000, (i) => {
    const t = i / 48000;
    const burst = (t >= 0.1 && t < 0.15) || (t >= 0.3 && t < 0.33) ? 2.4 : 0.18;
    const click = i === Math.round(0.2 * 48000) ? 1.5 : 0;
    return [
      burst * Math.sin(2 * Math.PI * 700 * t) + click,
      burst * 0.8 * Math.sin(2 * Math.PI * 510 * t + 0.2) - click * 0.7,
    ];
  });
}

function convolverInput() {
  const noiseL = xorshiftNoise(12345);
  const noiseR = xorshiftNoise(67890);
  return stereoChannels(48000, (i) => {
    const t = i / 48000;
    const burst = t < 0.12 ? Math.exp(-t * 30) : 0;
    const clickL = i === Math.round(0.2 * 48000) ? 0.8 : i === Math.round(0.35 * 48000) ? -0.6 : 0;
    const clickR = i === Math.round(0.25 * 48000) ? -0.7 : i === Math.round(0.4 * 48000) ? 0.5 : 0;
    return [burst * noiseL() + clickL, burst * noiseR() + clickR];
  });
}

function noiseInput(frames: number) {
  const noiseL = xorshiftNoise(24680);
  const noiseR = xorshiftNoise(13579);
  return stereoChannels(frames, () => [0.55 * noiseL(), 0.55 * noiseR()]);
}

function shaperInput() {
  return stereoChannels(12000, (i) => {
    const t = i / 48000;
    const x = 1.4 * (t / 0.25) * Math.sin(2 * Math.PI * 1000 * t);
    return [x, -0.9 * x];
  });
}

function sliced(pcm: PcmLike, startSeconds: number, seconds: number): PcmLike {
  const start = Math.round(startSeconds * pcm.sampleRate);
  const frames = Math.round(seconds * pcm.sampleRate);
  const channels = Array.from({ length: pcm.numberOfChannels }, (_, channel) =>
    pcm.getChannelData(channel).subarray(start, start + frames),
  );
  return {
    numberOfChannels: pcm.numberOfChannels,
    length: frames,
    sampleRate: pcm.sampleRate,
    duration: seconds,
    getChannelData: (channel) => channels[channel]!,
  };
}

/** Short Chromium references committed under fixtures/sound/chromium. */
export async function runFixtureReference<FilmT>(modules: FixtureModules<FilmT>): Promise<void> {
  const files: string[] = [];
  const write = async (name: string, pcm: PcmLike) => {
    await writePcm(name, pcm);
    files.push(name);
  };

  const compressor = await renderNodeChain(compressorInput(), 1, (context, source) => {
    const node = context.createDynamicsCompressor();
    node.threshold.value = -26;
    node.knee.value = 12;
    node.ratio.value = 1.6;
    node.attack.value = 0.003;
    node.release.value = 0.25;
    source.connect(node);
    node.connect(context.destination);
  });
  await write("compressor.wav", compressor);

  const limiter = await renderNodeChain(limiterInput(), 0.5, (context, source) => {
    const node = context.createDynamicsCompressor();
    node.threshold.value = -1.3;
    node.knee.value = 0;
    node.ratio.value = 20;
    node.attack.value = 0.0005;
    node.release.value = 0.08;
    source.connect(node);
    node.connect(context.destination);
  });
  await write("limiter.wav", limiter);

  const convolver = await renderNodeChain(convolverInput(), 1, (context, source) => {
    const node = context.createConvolver();
    node.buffer = modules.impulseBuffer(context);
    source.connect(node);
    node.connect(context.destination);
  });
  await write("convolver.wav", convolver);

  const biquads = await renderNodeChain(noiseInput(24000), 0.5, (context, source) => {
    const highpass = context.createBiquadFilter();
    highpass.type = "highpass";
    highpass.frequency.value = 22;
    const lowpass = context.createBiquadFilter();
    lowpass.type = "lowpass";
    lowpass.frequency.value = 5200;
    source.connect(highpass);
    highpass.connect(lowpass);
    lowpass.connect(context.destination);
  });
  await write("biquads.wav", biquads);

  const shaper = await renderNodeChain(shaperInput(), 0.25, (context, source) => {
    const node = context.createWaveShaper();
    node.curve = modules.clipCurve;
    node.oversample = "none";
    source.connect(node);
    node.connect(context.destination);
  });
  await write("waveshaper.wav", shaper);

  const params = modules.resolveSoundParams(modules.film);
  const rendered = await modules.renderAll(modules.film, params);
  const pull = rendered.stems.get("pull");
  const swell = rendered.stems.get("swell");
  if (!pull || !swell) throw new Error("rendered fixture stems missing");
  await write("pull-slice.wav", sliced(pull, 4, 0.5));
  await write("swell-slice.wav", sliced(swell, 26.5, 0.5));

  await bridge().finish({
    kind: "fixtures",
    files,
    sampleRate: 48000,
  });
}
