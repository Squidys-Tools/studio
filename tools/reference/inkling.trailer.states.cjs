// Frozen states for inkling's trailer, each reached in the trailer's own order:
// paste the tides link, open search, then type. `run` is page-side JS with k = window.__kit.
const SEARCH = 'input[aria-label="Search your mind"]';
const URL = "https://tides.example/harbor";

const paste = `
  k.paste(${JSON.stringify(URL)});
  for (let i = 0; i < 100; i++) {
    if ([...document.querySelectorAll('[data-bench="card"]')].some((card) => card.textContent.includes("tides.example"))) break;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  await k.quiet(1200, 12000);
`;

const openSearch = `
  const input = k.q(${JSON.stringify(SEARCH)});
  input.closest("label")?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  k.focusEl(input);
  await k.quiet(500, 5000);
`;

// The app debounces search by 220 ms. Stopping the clock immediately after typing
// freezes the library grid the debounce would replace, exactly as a mid-typing frame does.
const typeBeforeResults = (text) => `
  k.typeInto(input, ${JSON.stringify(text)});
  k.stopTimers();
`;

const typeAndWait = `
  k.typeInto(input, "in the rain");
`;

// Capture one beat of the result entrance. The first sign of the results grid is the
// card count dropping below the library grid's virtualized rows; freeze 140ms later.
const typeAndFreezeArrival = `
  k.typeInto(input, "in the rain");
  for (let i = 0; i < 100; i++) {
    if (document.querySelectorAll('[data-bench="card"]').length < 10) break;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  await new Promise((resolve) => setTimeout(resolve, 140));
  k.stopMotion(true);
`;

module.exports = [
  { name: "trailer-search-open", hash: "/", run: paste + openSearch },
  { name: "trailer-query-start", hash: "/", run: paste + openSearch + typeBeforeResults("in t") },
  { name: "trailer-query-full", hash: "/", run: paste + openSearch + typeBeforeResults("in the rain") },
  { name: "trailer-results-arrival", hash: "/", settle: false, run: paste + openSearch + typeAndFreezeArrival },
  { name: "trailer-results", hash: "/", run: paste + openSearch + typeAndWait },
];
