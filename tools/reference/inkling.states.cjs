// The inkling states the bake-off rasterizes. `run` is page-side JS with `k` = window.__kit.
const SEARCH = 'input[aria-label="Search your mind"]';
const focusSearch = `const input = k.q(${JSON.stringify(SEARCH)}); input.closest("label")?.dispatchEvent(new MouseEvent("click", { bubbles: true })); k.focusEl(input);`;
const search = (text, enter) =>
  `${focusSearch} await k.quiet(500, 5000); k.typeInto(input, ${JSON.stringify(text)});${enter ? ' await k.quiet(300, 3000); k.key(input, "Enter");' : ""}`;

module.exports = [
  { name: "rest", hash: "/", run: "" },
  { name: "search-focus", hash: "/", run: focusSearch },
  { name: "query-partial", hash: "/", run: search("in the ra", false) },
  { name: "results-rain", hash: "/", run: search("in the rain", true) },
  { name: "pasted-card", hash: "/", run: 'k.paste("https://tides.example/harbor");' },
  {
    name: "hover-hero",
    hash: "/",
    run: 'const r = k.q(\'[data-item-id="me-spidey-rain"]\').getBoundingClientRect(); k.hoverAt(r.x + r.width / 2, r.y + r.height / 2);',
  },
  { name: "note-open", hash: "/item/12", run: "" },
  { name: "pdf-open", hash: "/item/10", run: "" },
  { name: "video-open", hash: "/item/me-clip", run: "" },
  { name: "image-open", hash: "/item/me-spidey-rain", run: "" },
  {
    name: "space-japan",
    hash: "/",
    run: '[...document.querySelectorAll("a")].find((a) => a.textContent.includes("Japan, spring")).click();',
  },
  { name: "empty-results", hash: "/", run: search("zzqx submarine unicorn", true) },
];
