// Injected into the live inkling preview. Drives a state, stops motion, and freezes the
// DOM into static HTML: state pseudo-classes become classes, canvases become images,
// assets are listed for the main process to save beside the HTML.
(() => {
  if (window.__kit) return;
  const STATE = ["hover", "focus-visible", "focus-within", "focus", "active"];
  const stateClass = (name) => `__s-${name}`;
  const PSEUDO = /:(hover|focus-visible|focus-within|focus|active)(?![\w-])/g;
  const HAS_PSEUDO = /:(hover|focus-visible|focus-within|focus|active)(?![\w-])/;

  // Copy every rule using a state pseudo-class as a class rule right after it, same
  // specificity, so the state can be set explicitly and survives serialization.
  function duplicateStateRules(list) {
    for (let i = 0; i < list.length; i++) {
      const rule = list[i];
      if (rule.cssRules && rule.cssRules.length && !(rule instanceof CSSStyleRule)) {
        duplicateStateRules(rule.cssRules);
        continue;
      }
      if (!(rule instanceof CSSStyleRule)) continue;
      const sel = rule.selectorText;
      if (!sel || !HAS_PSEUDO.test(sel) || sel.includes("__s-")) continue;
      const next = sel.replace(PSEUDO, (_m, name) => `.${stateClass(name)}`);
      const text = rule.cssText.replace(sel, next);
      try {
        rule.parentStyleSheet && rule.parentRule == null
          ? rule.parentStyleSheet.insertRule(text, i + 1)
          : rule.parentRule.insertRule(text, i + 1);
        i++;
      } catch {
        // A selector Chromium refuses after rewriting; the state just will not show.
      }
    }
  }

  const sheets = () => [...document.styleSheets, ...(document.adoptedStyleSheets || [])];
  const ruleCounts = new WeakMap();
  function installStateRules() {
    for (const sheet of sheets()) {
      let rules;
      try {
        rules = sheet.cssRules;
      } catch {
        continue;
      }
      if (ruleCounts.get(sheet) === rules.length) continue;
      duplicateStateRules(rules);
      ruleCounts.set(sheet, rules.length);
    }
  }

  // Offscreen windows are never focused: focus() moves activeElement silently.
  const fire = (el, type, bubbles) =>
    el.dispatchEvent(new FocusEvent(type, { bubbles, composed: true }));
  function focusEl(el) {
    el.focus();
    fire(el, "focusin", true);
    fire(el, "focus", false);
    for (let n = el; n; n = n.parentElement) n.classList.add(stateClass("focus-within"));
    el.classList.add(stateClass("focus"));
    if (el.matches("input, textarea, [contenteditable]")) el.classList.add(stateClass("focus-visible"));
  }

  function hoverAt(x, y) {
    const top = document.elementFromPoint(x, y);
    if (!top) throw new Error(`nothing at ${x},${y}`);
    const init = { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, view: window };
    const chain = [];
    for (let n = top; n; n = n.parentElement) chain.push(n);
    for (const el of chain.reverse()) {
      el.classList.add(stateClass("hover"));
      el.dispatchEvent(new PointerEvent("pointerenter", { ...init, bubbles: false }));
      el.dispatchEvent(new MouseEvent("mouseenter", { ...init, bubbles: false }));
    }
    top.dispatchEvent(new PointerEvent("pointerover", init));
    top.dispatchEvent(new MouseEvent("mouseover", init));
    top.dispatchEvent(new PointerEvent("pointermove", init));
    top.dispatchEvent(new MouseEvent("mousemove", init));
    return top;
  }

  function typeInto(el, text) {
    const proto = el instanceof HTMLInputElement ? HTMLInputElement : HTMLTextAreaElement;
    const setter = Object.getOwnPropertyDescriptor(proto.prototype, "value").set;
    for (const char of text) {
      const k = { key: char, bubbles: true, cancelable: true, composed: true, view: window };
      el.dispatchEvent(new KeyboardEvent("keydown", k));
      setter.call(el, el.value + char);
      el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, data: char, inputType: "insertText" }));
      el.dispatchEvent(new KeyboardEvent("keyup", k));
    }
  }

  function key(el, name) {
    const k = { key: name, code: name, bubbles: true, cancelable: true, composed: true, view: window };
    el.dispatchEvent(new KeyboardEvent("keydown", k));
    el.dispatchEvent(new KeyboardEvent("keyup", k));
  }

  function paste(text) {
    const data = new DataTransfer();
    data.setData("text/plain", text);
    document.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data }));
  }

  const q = (sel) => {
    const el = document.querySelector(sel);
    if (!el) throw new Error(`no element for ${sel}`);
    return el;
  };

  // Resolves once the DOM has been quiet for `quietMs`, or after `maxMs` regardless.
  function quiet(quietMs = 1200, maxMs = 20000) {
    return new Promise((resolve) => {
      const start = performance.now();
      let last = performance.now();
      const obs = new MutationObserver(() => (last = performance.now()));
      obs.observe(document.documentElement, { subtree: true, childList: true, attributes: true, characterData: true });
      const tick = () => {
        const now = performance.now();
        const imgsDone = [...document.images].every((i) => i.complete);
        if ((now - last >= quietMs && imgsDone) || now - start > maxMs) {
          obs.disconnect();
          resolve({ waitedMs: Math.round(now - start), timedOut: now - start > maxMs });
        } else setTimeout(tick, 100);
      };
      setTimeout(tick, 100);
    });
  }

  // Clear every timer the page has already started, while leaving setTimeout usable for
  // the capture harness itself. Timer ids are sequential, so clearing up to a fresh id gets all.
  function stopTimers() {
    const top = setTimeout(() => {}, 0);
    for (let id = 0; id <= top; id++) {
      clearTimeout(id);
      clearInterval(id);
    }
  }

  // Stop everything that would move between the reference capture and the freeze.
  // With `freeze`, bake the current opacity/transform of every animated element into
  // inline style first, so the serialized HTML keeps this instant rather than the end.
  function stopMotion(freeze = false) {
    window.requestAnimationFrame = () => 0;
    // App timers (a toast's dismiss, a job poll) would change the DOM between the reference
    // capture and the freeze.
    stopTimers();
    window.setTimeout = () => 0;
    window.setInterval = () => 0;
    const animations = document.getAnimations();
    const targets = new Set();
    for (const a of animations) {
      if (freeze) {
        a.pause();
        const target = a.effect && a.effect.target;
        if (target) targets.add(target);
        continue;
      }
      const t = a.effect && a.effect.getTiming();
      if (t && t.iterations === Infinity) a.cancel();
      else {
        try {
          a.finish();
        } catch {
          a.cancel();
        }
      }
    }
    if (freeze) {
      for (const el of targets) {
        const computed = getComputedStyle(el);
        if (computed.opacity !== "1") el.style.opacity = computed.opacity;
        if (computed.transform !== "none") el.style.transform = computed.transform;
      }
      for (const a of animations) a.cancel();
    }
    const style = document.createElement("style");
    style.setAttribute("data-kit", "");
    style.textContent = "*,*::before,*::after{caret-color:transparent!important;transition:none!important;animation:none!important}";
    document.head.append(style);
    getSelection()?.removeAllRanges();
  }

  const visible = (r) => r.width > 0 && r.height > 0 && r.bottom > 0 && r.right > 0 && r.top < innerHeight && r.left < innerWidth;

  // Elements whose pixels are not in the DOM: the main process crops them from the
  // reference capture, except 2D canvases, which hand over their own buffer.
  function pixelSources() {
    const out = [];
    let n = 0;
    for (const el of document.querySelectorAll("canvas, video, iframe, object, embed")) {
      const r = el.getBoundingClientRect();
      if (!visible(r)) continue;
      const id = `px${n++}`;
      el.setAttribute("data-kit-px", id);
      let dataUrl = null;
      if (el instanceof HTMLCanvasElement) {
        try {
          if (el.getContext("2d")) dataUrl = el.toDataURL("image/png");
        } catch {
          dataUrl = null;
        }
      }
      out.push({ id, tag: el.tagName.toLowerCase(), dataUrl, rect: { x: r.x, y: r.y, width: r.width, height: r.height } });
    }
    return out;
  }

  const absolute = (u) => {
    try {
      return new URL(u, location.href).href;
    } catch {
      return null;
    }
  };

  // Serializes the document. `pixels` maps data-kit-px ids to local file names.
  function freeze(pixels) {
    const assets = new Map(); // absolute url -> local name
    const ext = (u) => {
      const m = /\.(woff2?|ttf|otf|png|jpe?g|webp|gif|svg|avif)(?:$|[?#])/i.exec(u);
      return m ? m[1].toLowerCase() : "bin";
    };
    const local = (u) => {
      if (!u || u.startsWith("data:") || u.startsWith("#")) return u;
      const abs = absolute(u);
      if (!abs || !/^https?:|^blob:/.test(abs)) return u;
      if (!assets.has(abs)) assets.set(abs, `assets/a${assets.size}.${ext(abs)}`);
      return assets.get(abs);
    };
    const rewriteUrls = (css, base) =>
      css.replace(/url\(\s*(["']?)([^"')]+)\1\s*\)/g, (_m, _q, u) => {
        if (u.startsWith("data:") || u.startsWith("#")) return `url("${u}")`;
        return `url("${local(new URL(u, base).href)}")`;
      });

    const cssParts = [];
    for (const sheet of sheets()) {
      try {
        const text = [...sheet.cssRules].map((r) => r.cssText).join("\n");
        if (sheet.ownerNode?.hasAttribute?.("data-kit")) {
          cssParts.push("*,*::before,*::after{caret-color:transparent!important;transition:none!important;animation:none!important}");
          continue;
        }
        cssParts.push(rewriteUrls(text, sheet.href || location.href));
      } catch {
        // Cross-origin sheet; the preview has none.
      }
    }

    for (const f of window.__kitFaces || []) {
      const d = f.descriptors;
      const family = String(f.family).replace(/^["']|["']$/g, "");
      const parts = [
        `font-family:"${family}"`,
        `src:${rewriteUrls(f.source, location.href)}`,
        `font-weight:${d.weight ?? "normal"}`,
        `font-style:${d.style ?? "normal"}`,
        "font-display:block",
      ];
      if (d.stretch) parts.push(`font-stretch:${d.stretch}`);
      if (d.unicodeRange) parts.push(`unicode-range:${d.unicodeRange}`);
      cssParts.unshift(`@font-face{${parts.join(";")}}`);
    }

    // Live properties that outerHTML does not carry.
    const live = document.documentElement;
    for (const el of live.querySelectorAll("input, textarea, select, option")) {
      if (el instanceof HTMLInputElement) {
        if (el.type === "checkbox" || el.type === "radio") el.toggleAttribute("checked", el.checked);
        else el.setAttribute("value", el.value);
      } else if (el instanceof HTMLTextAreaElement) el.textContent = el.value;
      else if (el instanceof HTMLOptionElement) el.toggleAttribute("selected", el.selected);
    }
    const scrolled = [];
    for (const el of live.querySelectorAll("*")) {
      if (el.scrollTop || el.scrollLeft) scrolled.push({ sel: el.tagName.toLowerCase() + (el.getAttribute("data-bench") ? `[data-bench=${el.getAttribute("data-bench")}]` : ""), top: el.scrollTop, left: el.scrollLeft });
    }
    const topLayer = [...live.querySelectorAll("dialog[open], :popover-open")].length;

    const clone = live.cloneNode(true);
    for (const el of clone.querySelectorAll("script, noscript, link, style, template, meta[http-equiv]")) el.remove();
    for (const el of clone.querySelectorAll("*")) {
      for (const attr of [...el.attributes]) {
        if (/^on/i.test(attr.name) || attr.name === "data-style-src") el.removeAttribute(attr.name);
      }
      if (el.hasAttribute("style")) el.setAttribute("style", rewriteUrls(el.getAttribute("style"), location.href));
    }
    for (const img of clone.querySelectorAll("img")) {
      const liveImg = live.querySelector(`img[data-kit-img="${img.getAttribute("data-kit-img")}"]`);
      const src = liveImg?.currentSrc || img.getAttribute("src");
      img.removeAttribute("srcset");
      img.removeAttribute("sizes");
      img.removeAttribute("loading");
      img.removeAttribute("data-kit-img");
      if (src) img.setAttribute("src", local(src));
    }
    for (const el of clone.querySelectorAll("source")) el.remove();
    for (const el of clone.querySelectorAll("[href]")) {
      if (el.namespaceURI === "http://www.w3.org/2000/svg" && el.getAttribute("href").startsWith("#")) continue;
      if (el.tagName === "A") el.setAttribute("href", "#");
    }
    for (const el of clone.querySelectorAll("image")) {
      const h = el.getAttribute("href") || el.getAttribute("xlink:href");
      if (h) el.setAttribute("href", local(h));
    }
    for (const el of clone.querySelectorAll("[data-kit-px]")) {
      const id = el.getAttribute("data-kit-px");
      const file = pixels[id];
      const img = document.createElement("img");
      for (const attr of el.attributes) {
        if (!["width", "height", "src", "data-kit-px", "controls", "autoplay", "poster"].includes(attr.name)) img.setAttribute(attr.name, attr.value);
      }
      const r = live.querySelector(`[data-kit-px="${id}"]`).getBoundingClientRect();
      // A replaced canvas keeps its laid-out box even where CSS left the size implicit.
      img.setAttribute("style", `${img.getAttribute("style") || ""};width:${r.width}px;height:${r.height}px;display:${getComputedStyle(live.querySelector(`[data-kit-px="${id}"]`)).display}`);
      if (file) img.setAttribute("src", file);
      el.replaceWith(img);
    }
    const head = clone.querySelector("head") || clone.insertBefore(document.createElement("head"), clone.firstChild);
    const meta = document.createElement("meta");
    meta.setAttribute("charset", "utf-8");
    head.prepend(meta);
    const style = document.createElement("style");
    style.textContent = cssParts.join("\n");
    head.append(style);

    const html = `<!doctype html>\n${clone.outerHTML}`;
    return { html, assets: [...assets].map(([url, file]) => ({ url, file })), scrolled, topLayer, cssBytes: style.textContent.length };
  }

  function tagImages() {
    let n = 0;
    for (const img of document.images) img.setAttribute("data-kit-img", String(n++));
  }

  async function fetchAsset(url) {
    const res = await fetch(url);
    if (!res.ok) throw new Error(`${res.status} ${url}`);
    const buf = new Uint8Array(await res.arrayBuffer());
    let bin = "";
    for (let i = 0; i < buf.length; i += 0x8000) bin += String.fromCharCode(...buf.subarray(i, i + 0x8000));
    return btoa(bin);
  }

  window.__kit = { installStateRules, focusEl, hoverAt, typeInto, key, paste, q, quiet, stopTimers, stopMotion, pixelSources, freeze, tagImages, fetchAsset, stateClass };
})();
