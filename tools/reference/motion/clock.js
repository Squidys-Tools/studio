// The capture's virtual clock, installed in the app's own window before any app script.
// It replaces timers, requestAnimationFrame, idle callbacks, Date and performance.now, and
// pins Web/CSS animations and media to virtual time, so every frame of a recording is the
// app at exactly that moment. Semantics follow the twin capture that filmed the ground
// truth (inkling's tools/studio/src/clock/virtualClock.ts): rAF on an install-anchored
// 60 Hz grid, timers interleaved in due order, the frame at the target fired last, then
// a settle of real macrotask turns so framework schedulers flush.
"use strict";

const CLOCK_EPOCH = Date.UTC(2026, 0, 1);
const FRAME_MS = 1000 / 60;
const MAX_EVENTS_SAME_TIME = 1_000;
const MAX_EVENTS_PER_ADVANCE = 100_000;
const SETTLE_QUIET_ROUNDS = 2;
const SETTLE_MAX_ROUNDS = 100;
const RESOURCES_BUDGET_MS = 2_000;
const REAL_FRAME_STARVE_MS = 100;
const IDLE_TIME_REMAINING_MS = 50;

function installVirtualClock(win) {
  const realSetTimeout = win.setTimeout.bind(win);
  const realRaf = win.requestAnimationFrame ? win.requestAnimationFrame.bind(win) : null;
  const RealMessageChannel = win.MessageChannel;
  const RealMutationObserver = win.MutationObserver;
  const RealDate = win.Date;

  let v = 0;
  let nextId = 1;
  let nextSeq = 1;

  // Timer heap ordered by (due, insertion sequence).
  const timersById = new Map();
  const heap = [];
  const before = (a, b) => a.due - b.due || a.seq - b.seq;
  const heapPush = (entry) => {
    heap.push(entry);
    let i = heap.length - 1;
    while (i > 0) {
      const parent = (i - 1) >> 1;
      if (before(heap[i], heap[parent]) >= 0) break;
      [heap[i], heap[parent]] = [heap[parent], heap[i]];
      i = parent;
    }
  };
  const heapPop = () => {
    const top = heap[0];
    const last = heap.pop();
    if (heap.length > 0 && last) {
      heap[0] = last;
      let i = 0;
      for (;;) {
        const left = 2 * i + 1;
        const right = left + 1;
        let smallest = i;
        if (left < heap.length && before(heap[left], heap[smallest]) < 0) smallest = left;
        if (right < heap.length && before(heap[right], heap[smallest]) < 0) smallest = right;
        if (smallest === i) break;
        [heap[i], heap[smallest]] = [heap[smallest], heap[i]];
        i = smallest;
      }
    }
    return top;
  };
  const peekDueTimer = () => {
    while (heap.length > 0 && !timersById.has(heap[0].id)) heapPop();
    return heap[0];
  };
  const scheduleTimer = (callback, ms, period, args) => {
    const id = nextId++;
    const delay = Math.max(0, Number.isFinite(ms) ? ms : 0);
    const entry = { id, seq: nextSeq++, due: v + delay, period, callback, args };
    timersById.set(id, entry);
    heapPush(entry);
    return id;
  };

  // A callback registered during frame f fires in a later frame, never in f itself.
  const rafCallbacks = new Map();
  const idleCallbacks = new Map();
  const idleTimeoutCallbacks = new Map();

  // Animations and media are pinned to the virtual time at which they were first seen.
  const animationStarts = new WeakMap();
  const mediaStarts = new WeakMap();
  const scanAnimations = () => {
    let animations;
    try {
      animations = win.document.getAnimations();
    } catch {
      return;
    }
    for (const animation of animations) {
      let start = animationStarts.get(animation);
      if (!start) {
        let delay = 0;
        try {
          const timing = animation.effect && animation.effect.getTiming().delay;
          if (typeof timing === "number" && Number.isFinite(timing)) delay = timing;
        } catch {}
        let rate = 1;
        try {
          if (Number.isFinite(animation.playbackRate) && animation.playbackRate !== 0) rate = animation.playbackRate;
        } catch {}
        start = { v0: v, initial: Math.max(0, -delay), rate };
        animationStarts.set(animation, start);
      }
      try {
        if (animation.playState !== "paused") animation.pause();
        const at = start.initial + (v - start.v0) * start.rate;
        if (animation.currentTime !== at) animation.currentTime = at;
      } catch {}
    }
  };
  const scanMedia = () => {
    let nodes;
    try {
      nodes = win.document.querySelectorAll("video,audio");
    } catch {
      return;
    }
    for (const el of nodes) {
      try {
        el.pause();
        if (!mediaStarts.has(el)) mediaStarts.set(el, { v0: v, t0: el.currentTime || 0 });
        const start = mediaStarts.get(el);
        const at = start.t0 + (v - start.v0) / 1000;
        if (Number.isFinite(at) && Math.abs((el.currentTime || 0) - at) > 0.001) el.currentTime = at;
      } catch {}
    }
  };
  const scan = () => {
    scanAnimations();
    scanMedia();
  };

  let mutationCount = 0;
  try {
    new RealMutationObserver(() => {
      mutationCount++;
    }).observe(win.document, { childList: true, subtree: true, attributes: true, characterData: true });
  } catch {}

  const warnings = new Set();
  const warn = (kind, message) => {
    if (warnings.has(kind)) return;
    warnings.add(kind);
    console.warn(`[virtual-clock] ${message}`);
  };

  let spentTotal = 0;
  let spentSameTime = 0;
  let spentLastTime = -1;
  let budgetTripped = false;
  const spendEvent = (at) => {
    spentTotal++;
    if (at === spentLastTime) spentSameTime++;
    else {
      spentSameTime = 1;
      spentLastTime = at;
    }
    if (spentTotal > MAX_EVENTS_PER_ADVANCE || spentSameTime > MAX_EVENTS_SAME_TIME) {
      if (!budgetTripped) {
        budgetTripped = true;
        warn("budget", `event budget tripped at virtual ${Math.round(at)} ms; dropping due work`);
      }
      return false;
    }
    return true;
  };
  const runGuarded = (fn) => {
    try {
      fn();
    } catch (error) {
      console.error("[virtual-clock] callback error", error);
    }
  };
  // `await null` yields to the real microtask queue, as a browser drains it after each callback.
  const drainMicrotasks = async () => {
    await null;
  };

  const fireTimer = async (entry) => {
    heapPop();
    timersById.delete(entry.id);
    if (entry.period > 0) {
      entry.due += entry.period;
      timersById.set(entry.id, entry);
      heapPush(entry);
    }
    runGuarded(() => entry.callback.apply(win, entry.args));
    await drainMicrotasks();
    scan();
  };
  const fireFrame = async (timestamp) => {
    for (const id of [...rafCallbacks.keys()]) {
      const entry = rafCallbacks.get(id);
      if (!entry || entry.at >= timestamp) continue;
      rafCallbacks.delete(id);
      runGuarded(() => entry.callback(timestamp));
      await drainMicrotasks();
    }
    scan();
  };
  const fireIdleById = async (id, didTimeout) => {
    const map = didTimeout ? idleTimeoutCallbacks : idleCallbacks;
    const callback = map.get(id);
    if (!callback) return;
    map.delete(id);
    runGuarded(() => callback({ didTimeout, timeRemaining: () => (didTimeout ? 0 : IDLE_TIME_REMAINING_MS) }));
    await drainMicrotasks();
    scan();
  };

  let nextFrameN = 1;
  const frameTime = (n) => n * FRAME_MS;
  const dropDueTimers = (time) => {
    for (const entry of heap) if (timersById.has(entry.id) && entry.due <= time) timersById.delete(entry.id);
  };

  const pump = async (target) => {
    let finalBatchFired = false;
    for (;;) {
      while (frameTime(nextFrameN) < v) nextFrameN++;
      const timer = peekDueTimer();
      const tDue = timer ? timer.due : Infinity;
      const ft = frameTime(nextFrameN);
      const framesOutstanding = rafCallbacks.size > 0;
      const hasTimer = timer !== undefined && tDue <= target;
      const hasFrame = framesOutstanding && ft < target;
      if (hasTimer && (!hasFrame || tDue <= ft)) {
        v = Math.max(v, tDue);
        if (!spendEvent(tDue)) {
          dropDueTimers(tDue);
          if (spentTotal > MAX_EVENTS_PER_ADVANCE) {
            v = target;
            return;
          }
          continue;
        }
        await fireTimer(timer);
        continue;
      }
      if (hasFrame) {
        v = Math.max(v, ft);
        nextFrameN++;
        if (!spendEvent(ft)) {
          v = target;
          return;
        }
        await fireFrame(ft);
        continue;
      }
      if (!finalBatchFired) {
        finalBatchFired = true;
        v = target;
        if (framesOutstanding) {
          if (!spendEvent(target)) return;
          await fireFrame(target);
        }
        continue;
      }
      break;
    }
  };
  const pumpDueTimersNow = async () => {
    let fired = 0;
    for (;;) {
      const timer = peekDueTimer();
      if (!timer || timer.due > v) return fired;
      if (!spendEvent(timer.due)) {
        dropDueTimers(timer.due);
        return fired;
      }
      fired++;
      await fireTimer(timer);
    }
  };
  const firePendingIdle = async () => {
    for (const id of [...idleCallbacks.keys()]) await fireIdleById(id, false);
  };

  const channel = RealMessageChannel ? new RealMessageChannel() : null;
  let turnResolve = null;
  if (channel) {
    channel.port1.onmessage = () => {
      const resolve = turnResolve;
      turnResolve = null;
      if (resolve) resolve();
    };
  }
  const channelTurn = () =>
    new Promise((resolve) => {
      if (channel) {
        turnResolve = resolve;
        channel.port2.postMessage(null);
      } else realSetTimeout(resolve, 0);
    });
  const realTurn = async () => {
    await new Promise((resolve) => realSetTimeout(resolve, 0));
    await channelTurn();
  };
  const realDelay = (ms) => new Promise((resolve) => realSetTimeout(resolve, ms));
  const realFrame = () =>
    new Promise((resolve) => {
      let done = false;
      const finish = () => {
        if (!done) {
          done = true;
          resolve();
        }
      };
      if (realRaf) realRaf(finish);
      else realSetTimeout(finish, 0);
      realSetTimeout(finish, REAL_FRAME_STARVE_MS);
    });
  const awaitResources = async () => {
    const doc = win.document;
    const waits = [];
    try {
      if (doc.fonts && doc.fonts.ready) waits.push(doc.fonts.ready.catch(() => {}));
    } catch {}
    try {
      for (const img of doc.images) if (!img.complete && img.decode) waits.push(img.decode().catch(() => {}));
    } catch {}
    if (waits.length === 0) return;
    let timedOut = false;
    await Promise.race([Promise.all(waits), realDelay(RESOURCES_BUDGET_MS).then(() => (timedOut = true))]);
    if (timedOut) warn("resources", "image decode or fonts still pending after the budget");
  };
  const settle = async () => {
    await firePendingIdle();
    let quiet = 0;
    let lastMutations = mutationCount;
    for (let round = 1; ; round++) {
      if (round > SETTLE_MAX_ROUNDS) {
        warn("settle", `page not quiet after ${SETTLE_MAX_ROUNDS} rounds`);
        break;
      }
      const fired = await pumpDueTimersNow();
      scan();
      await realTurn();
      scan();
      if (fired > 0 || mutationCount !== lastMutations) {
        quiet = 0;
        lastMutations = mutationCount;
      } else if (++quiet >= SETTLE_QUIET_ROUNDS) break;
    }
  };
  const step = async (ms) => {
    if (!Number.isFinite(ms)) return;
    if (ms < v) warn("backwards", `advanceTo(${ms}) is behind virtual time ${v}`);
    const target = Math.max(ms, v);
    spentTotal = 0;
    spentSameTime = 0;
    spentLastTime = -1;
    budgetTripped = false;
    scan();
    await pump(target);
    await settle();
    scan();
    await awaitResources();
    await realFrame();
    await realFrame();
  };
  let tail = Promise.resolve();
  const advanceTo = (ms) => {
    const run = tail.then(() => step(ms));
    tail = run.catch(() => {});
    return run;
  };

  win.setTimeout = (callback, ms, ...args) =>
    typeof callback === "function" ? scheduleTimer(callback, ms === undefined ? 0 : +ms, 0, args) : nextId++;
  win.clearTimeout = (id) => {
    if (id !== undefined) timersById.delete(id);
  };
  win.setInterval = (callback, ms, ...args) => {
    if (typeof callback !== "function") return nextId++;
    const raw = ms === undefined ? 0 : +ms;
    const period = Math.max(1, Number.isFinite(raw) ? raw : 0);
    return scheduleTimer(callback, period, period, args);
  };
  win.clearInterval = win.clearTimeout;
  win.requestAnimationFrame = (callback) => {
    const id = nextId++;
    rafCallbacks.set(id, { callback, at: v });
    return id;
  };
  win.cancelAnimationFrame = (id) => {
    rafCallbacks.delete(id);
  };
  win.requestIdleCallback = (callback, options) => {
    const id = nextId++;
    if (options && options.timeout !== undefined) {
      idleTimeoutCallbacks.set(id, callback);
      scheduleTimer(() => void fireIdleById(id, true), Math.max(0, +options.timeout), 0, []);
    } else idleCallbacks.set(id, callback);
    return id;
  };
  win.cancelIdleCallback = (id) => {
    idleCallbacks.delete(id);
    idleTimeoutCallbacks.delete(id);
  };
  win.Date = new Proxy(RealDate, {
    construct(_target, args) {
      return args.length === 0 ? new RealDate(CLOCK_EPOCH + v) : Reflect.construct(RealDate, args);
    },
    apply() {
      return new RealDate(CLOCK_EPOCH + v).toString();
    },
    get(target, prop, receiver) {
      if (prop === "now") return () => Math.round(CLOCK_EPOCH + v);
      return Reflect.get(target, prop, receiver);
    },
  });
  try {
    Object.defineProperty(win.performance, "now", { configurable: true, writable: true, value: () => v });
    Object.defineProperty(win.performance, "timeOrigin", { configurable: true, get: () => CLOCK_EPOCH });
  } catch {
    warn("performance", "performance.now could not be virtualized");
  }

  return { now: () => v, advanceTo, real: { setTimeout: realSetTimeout, delay: realDelay, now: () => RealDate.now() } };
}

module.exports = { installVirtualClock };
