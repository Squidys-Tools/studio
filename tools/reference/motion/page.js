// Page half of the motion recorder, installed by preload.cjs into the app's own window
// before any app script runs. It owns the virtual clock, plays the film's script as
// input (pointer, click, type, key, capture, scroll), and samples the recorded elements
// after every frame. Nothing here knows the app; the job names its selectors.
"use strict";

const { installVirtualClock } = require("./clock.js");

const HOVER_CLASS = "motion-hover";
const FOCUSABLE = "button, a[href], input, textarea, select, summary, [tabindex]";

const clamp01 = (x) => Math.min(1, Math.max(0, x));
const inOutCubic = (u) => (u < 0.5 ? 4 * u * u * u : 1 - Math.pow(-2 * u + 2, 3) / 2);
const lerp = (a, b, k) => a + (b - a) * k;

// Offscreen windows are never focused: element.focus() moves activeElement without
// firing focus events, so frameworks never see it. Synthesize them when the browser didn't.
function installFocusSynthesis(win) {
  const proto = win.HTMLElement.prototype;
  const nativeFocus = proto.focus;
  const nativeBlur = proto.blur;
  const fire = (el, a, b) => {
    el.dispatchEvent(new win.FocusEvent(a, { bubbles: true, composed: true }));
    el.dispatchEvent(new win.FocusEvent(b, { bubbles: false, composed: true }));
  };
  const spied = (type, call) => {
    let fired = false;
    const spy = () => (fired = true);
    win.document.addEventListener(type, spy, { capture: true, once: true });
    call();
    win.document.removeEventListener(type, spy, { capture: true });
    return fired;
  };
  proto.focus = function focus(options) {
    const before = win.document.activeElement;
    if (spied("focusin", () => nativeFocus.call(this, options))) return;
    const after = win.document.activeElement;
    if (after === before) return;
    if (before instanceof win.HTMLElement) fire(before, "focusout", "blur");
    if (after === this) fire(this, "focusin", "focus");
  };
  proto.blur = function blur() {
    const wasActive = win.document.activeElement === this;
    if (!spied("focusout", () => nativeBlur.call(this)) && wasActive && win.document.activeElement !== this)
      fire(this, "focusout", "blur");
  };
}

// Untrusted events never trigger :hover, so every :hover rule gets a class twin.
const scannedSheets = new WeakSet();
function installHoverEmulation(doc) {
  const out = [];
  const scan = (rules) => {
    for (const rule of rules) {
      if (rule instanceof doc.defaultView.CSSStyleRule && rule.selectorText.includes(":hover"))
        out.push(`${rule.selectorText.replaceAll(":hover", `.${HOVER_CLASS}`)}{${rule.style.cssText}}`);
      else if (rule.cssRules) scan(rule.cssRules);
    }
  };
  for (const sheet of doc.styleSheets) {
    if (scannedSheets.has(sheet)) continue;
    try {
      scan(sheet.cssRules);
      scannedSheets.add(sheet);
    } catch {}
  }
  if (!out.length) return;
  const style = doc.createElement("style");
  style.textContent = out.join("\n");
  doc.head.append(style);
}

// The macOS arrow inkling's twin draws (tools/studio/src/twin/pointer.ts there): black fill,
// white edge, hotspot at the tip. Full-page references show it; sprite recording must not.
const ARROW = "M4.5 1.5 L4.5 27.5 L10 22.5 L13.8 31 L17.3 29.2 L13.5 21 L21 20.5 Z";

function createArrow(doc) {
  const ns = "http://www.w3.org/2000/svg";
  const overlay = doc.createElementNS(ns, "svg");
  overlay.setAttribute("width", "22");
  overlay.setAttribute("height", "32");
  overlay.setAttribute("viewBox", "0 0 22 32");
  overlay.setAttribute("style", "position:fixed;left:0;top:0;z-index:2147483647;pointer-events:none;will-change:transform");
  const arrow = doc.createElementNS(ns, "path");
  arrow.setAttribute("d", ARROW);
  arrow.setAttribute("fill", "black");
  arrow.setAttribute("stroke", "white");
  arrow.setAttribute("stroke-width", "2");
  arrow.setAttribute("stroke-linejoin", "round");
  arrow.setAttribute("paint-order", "stroke");
  overlay.append(arrow);
  doc.body.append(overlay);
  return overlay;
}

function createPointer(win, { arrow = false } = {}) {
  const doc = win.document;
  const position = { x: win.innerWidth / 2, y: win.innerHeight / 2 };
  const overlay = arrow ? createArrow(doc) : null;
  const place = () => {
    if (overlay) overlay.style.transform = `translate(${position.x}px, ${position.y}px)`;
  };
  place();
  let chain = [];
  const chainOf = (el) => {
    const out = [];
    for (let n = el; n; n = n.parentElement) out.push(n);
    return out;
  };
  const fire = (el, Type, kind, bubbles, related = null) =>
    el.dispatchEvent(
      new Type(kind, {
        bubbles,
        cancelable: true,
        composed: true,
        view: win,
        button: 0,
        buttons: 0,
        clientX: position.x,
        clientY: position.y,
        relatedTarget: related,
      }),
    );
  function moveTo(x, y) {
    position.x = x;
    position.y = y;
    place();
    installHoverEmulation(doc);
    const top = doc.elementFromPoint(x, y);
    const next = chainOf(top);
    if (next[0] !== chain[0]) {
      const common = next.find((el) => chain.includes(el));
      for (const el of chain) {
        if (el === common) break;
        fire(el, win.PointerEvent, "pointerout", true, next[0]);
        fire(el, win.MouseEvent, "mouseout", true, next[0]);
      }
      for (const el of [...chain].reverse()) {
        if (el === common) break;
        el.classList.remove(HOVER_CLASS);
        fire(el, win.PointerEvent, "pointerleave", false, next[0]);
        fire(el, win.MouseEvent, "mouseleave", false, next[0]);
      }
      for (const el of next) {
        if (el === common) break;
        fire(el, win.PointerEvent, "pointerover", true, chain[0] ?? null);
        fire(el, win.MouseEvent, "mouseover", true, chain[0] ?? null);
      }
      for (const el of [...next].reverse()) {
        if (el === common) break;
        el.classList.add(HOVER_CLASS);
        fire(el, win.PointerEvent, "pointerenter", false, chain[0] ?? null);
        fire(el, win.MouseEvent, "mouseenter", false, chain[0] ?? null);
      }
      chain = next;
    }
    if (top) {
      fire(top, win.PointerEvent, "pointermove", true);
      fire(top, win.MouseEvent, "mousemove", true);
    }
  }
  return { position, moveTo };
}

// Plays resolved film actions (`film dump`) as input. Discrete actions fire once when
// their time passes; continuous ones are re-applied at their eased state every seek.
function createDirector(win, actions, targets, pointer) {
  const doc = win.document;
  const selectorFor = (target) => {
    if (!target.startsWith("@")) return target;
    const selector = targets[target.slice(1)];
    if (!selector) throw new Error(`motion: the job maps no app selector for film target ${target}`);
    return selector;
  };
  const find = (target) => {
    const el = doc.querySelector(selectorFor(target));
    if (!el) throw new Error(`motion: nothing matches film target ${target} (${selectorFor(target)})`);
    return el;
  };
  const continuous = (a) => a.do === "pointer" || a.do === "scroll" || a.do === "type";
  const sorted = [...actions].sort((a, b) => a.at - b.at);
  const pointerFrom = new Map();
  const scrollFrom = new Map();
  const typed = new Map();

  const button = (hit, kind, down) => {
    const init = {
      bubbles: true,
      cancelable: true,
      composed: true,
      view: win,
      clientX: pointer.position.x,
      clientY: pointer.position.y,
      button: 0,
      buttons: down ? 1 : 0,
      detail: 1,
    };
    hit.dispatchEvent(new win.PointerEvent(`pointer${kind}`, init));
    hit.dispatchEvent(new win.MouseEvent(`mouse${kind}`, init));
  };
  const click = (target) => {
    const el = find(target);
    const r = el.getBoundingClientRect();
    const x = r.left + r.width / 2;
    const y = r.top + r.height / 2;
    if (Math.hypot(pointer.position.x - x, pointer.position.y - y) > 0.5) pointer.moveTo(x, y);
    const hit = doc.elementFromPoint(x, y);
    if (!hit) throw new Error(`motion: ${target} centres outside the viewport`);
    button(hit, "down", true);
    const focusTarget =
      hit.closest(FOCUSABLE) ??
      hit.closest("label")?.querySelector("input, textarea, select") ??
      (el.matches(FOCUSABLE) ? el : null);
    if (focusTarget instanceof win.HTMLElement) focusTarget.focus();
    button(hit, "up", false);
    hit.dispatchEvent(
      new win.MouseEvent("click", { bubbles: true, cancelable: true, composed: true, view: win, clientX: x, clientY: y, button: 0, detail: 1 }),
    );
  };
  const keyInit = (key) => ({ key, bubbles: true, cancelable: true, composed: true, view: win });
  const key = (name) => {
    const el = doc.activeElement ?? doc.body;
    el.dispatchEvent(new win.KeyboardEvent("keydown", keyInit(name)));
    el.dispatchEvent(new win.KeyboardEvent("keyup", keyInit(name)));
  };
  const typeChar = (field, char) => {
    field.dispatchEvent(new win.KeyboardEvent("keydown", keyInit(char)));
    const proto = field instanceof win.HTMLInputElement ? win.HTMLInputElement : win.HTMLTextAreaElement;
    const setter = Object.getOwnPropertyDescriptor(proto.prototype, "value").set;
    const caret = field.selectionStart ?? field.value.length;
    const end = field.selectionEnd ?? caret;
    setter.call(field, field.value.slice(0, caret) + char + field.value.slice(end));
    field.setSelectionRange(caret + char.length, caret + char.length);
    field.dispatchEvent(
      new win.InputEvent("input", { bubbles: true, cancelable: true, composed: true, data: char, inputType: "insertText", view: win }),
    );
    field.dispatchEvent(new win.KeyboardEvent("keyup", keyInit(char)));
  };
  const discrete = (a) => {
    if (a.do === "click") click(a.target);
    else if (a.do === "key") key(a.key);
    else if (a.do === "capture") {
      const data = new win.DataTransfer();
      data.setData("text/plain", a.url);
      doc.dispatchEvent(new win.ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data }));
    } else if (a.do === "navigate") win.location.hash = a.hash;
  };
  const continuousAt = (a, time) => {
    const u = (d) => (d <= 0 ? 1 : clamp01((time - a.at) / d));
    if (a.do === "pointer") {
      if (!pointerFrom.has(a)) pointerFrom.set(a, { ...pointer.position });
      const from = pointerFrom.get(a);
      const k = inOutCubic(u(a.duration));
      const x = lerp(from.x, a.to[0], k);
      const y = lerp(from.y, a.to[1], k);
      if (Math.hypot(x - pointer.position.x, y - pointer.position.y) > 0.05) pointer.moveTo(x, y);
    } else if (a.do === "scroll") {
      const el = find(a.target);
      if (!scrollFrom.has(a)) scrollFrom.set(a, el.scrollTop);
      el.scrollTop = scrollFrom.get(a) + a.by * inOutCubic(u(a.duration));
    } else if (a.do === "type") {
      if (!typed.has(a)) {
        const field = find(a.target);
        field.focus();
        field.setSelectionRange(field.value.length, field.value.length);
        typed.set(a, { field, count: 0 });
      }
      const state = typed.get(a);
      const elapsed = time - a.at;
      const due = elapsed < 0 ? 0 : Math.min(a.text.length, Math.floor(elapsed * a.cps + 1));
      while (state.count < due) typeChar(state.field, a.text[state.count++]);
    }
  };

  let last = -Infinity;
  let nextDiscrete = 0;
  return (seconds) => {
    if (seconds < last) throw new Error(`motion: seek backwards from ${last} to ${seconds}`);
    while (nextDiscrete < sorted.length && sorted[nextDiscrete].at <= seconds) {
      const a = sorted[nextDiscrete++];
      if (continuous(a) || a.at <= last) continue;
      for (const move of sorted) if (continuous(move) && move.at <= a.at) continuousAt(move, a.at);
      discrete(a);
    }
    for (const move of sorted) if (continuous(move) && move.at <= seconds) continuousAt(move, seconds);
    last = seconds;
  };
}

const rectOf = (r) => ({ x: r.left, y: r.top, w: r.width, h: r.height });

// The element's box with every animation on it and its ancestors set to its resting
// end (or start, for infinite ones): where a frozen copy of the app has it.
function restRect(win, el) {
  const animations = win.document.getAnimations().filter((a) => {
    const target = a.effect && a.effect.target;
    return target && (target === el || target.contains(el));
  });
  const saved = animations.map((a) => a.currentTime);
  for (const a of animations) {
    try {
      const end = a.effect.getComputedTiming().endTime;
      a.currentTime = Number.isFinite(end) ? end : 0;
    } catch {}
  }
  const rect = rectOf(el.getBoundingClientRect());
  animations.forEach((a, i) => {
    try {
      a.currentTime = saved[i];
    } catch {}
  });
  return rect;
}

function sample(win, spec) {
  const el = win.document.querySelector(spec.selector);
  if (!el) return { visible: false };
  const rect = rectOf(el.getBoundingClientRect());
  let opacity = 1;
  for (let n = el; n && n.nodeType === 1; n = n.parentElement) opacity *= parseFloat(win.getComputedStyle(n).opacity);
  const shown =
    el.isConnected &&
    rect.w > 0 &&
    rect.h > 0 &&
    el.checkVisibility({ visibilityProperty: true }) &&
    rect.x < win.innerWidth &&
    rect.y < win.innerHeight &&
    rect.x + rect.w > 0 &&
    rect.y + rect.h > 0;
  if (!shown) return { visible: false };
  const out = { visible: true, rect, rest: restRect(win, el), opacity };
  if (spec.mode === "canvas") {
    if (!(el instanceof win.HTMLCanvasElement)) throw new Error(`motion: ${spec.selector} is not a canvas`);
    out.image = el.toDataURL("image/png");
  }
  return out;
}

function installMotionPage(win, job) {
  installFocusSynthesis(win);
  const clock = installVirtualClock(win);
  let director = null;
  let pointer = null;

  const elementShown = (selector) =>
    new Promise((resolve) => {
      if (win.document.querySelector(selector)) return resolve();
      const observer = new win.MutationObserver(() => {
        if (win.document.querySelector(selector)) {
          observer.disconnect();
          resolve();
        }
      });
      observer.observe(win.document, { childList: true, subtree: true });
    });

  const ready = (async () => {
    if (win.document.readyState === "loading")
      await new Promise((resolve) => win.document.addEventListener("DOMContentLoaded", resolve, { once: true }));
    await elementShown(job.ready || "body");
    // Asynchronous startup (data reads, workers, sockets) runs on real time while the
    // virtual clock is parked at 0; give it bootMs so state the reference shows from its
    // first frame is in place before the warm-up runs.
    if (job.bootMs) await clock.real.delay(job.bootMs);
    await clock.advanceTo(job.warmMs);
    await win.document.fonts.ready;
    const deadline = clock.real.now() + 10_000;
    for (const img of win.document.images) {
      if (clock.real.now() > deadline) break;
      if (img.loading === "lazy") img.loading = "eager";
      await Promise.race([img.decode().catch(() => {}), clock.real.delay(Math.max(0, deadline - clock.real.now()))]);
    }
    installHoverEmulation(win.document);
    pointer = createPointer(win, { arrow: job.mode === "full-page" });
    director = createDirector(win, job.actions, job.targets || {}, pointer);
  })();

  win.__motion = {
    ready,
    async seek(seconds) {
      await ready;
      director(seconds);
      await clock.advanceTo(job.warmMs + seconds * 1000);
      return job.elements.map((spec) => sample(win, spec));
    },
  };
}

module.exports = { installMotionPage };
