// What record-motion.ts needs to know about inkling: how its preview build boots under the
// twin capture's clock, which app elements the film's @anchors mean, and which elements
// animate continuously. Run against inkling's preview build (dist/web), read-only.
const SEARCH_INPUT = 'input[aria-label="Search your mind"]';

module.exports = {
  start: "#/",
  // The seeded library's cards are the first real content; the twin capture warms the
  // clock 1.5 s from there before film time 0.
  ready: '[data-bench="grid"] article[data-bench="card"]',
  warmMs: 1500,
  // The library's active-job count arrives asynchronously after the cards. In the twin
  // capture it is in place before the warm-up, so the sidebar mascot is already in its
  // busy `notify` pose at frame 0; without this wait the pose change lands mid-film.
  bootMs: 1000,
  viewport: { width: 1440, height: 900, scale: 2 },
  targets: {
    // The input is visually hidden inside the resting pill, so a click lands on the pill.
    "search-pill": `label:has(${SEARCH_INPUT})`,
    "search-field": SEARCH_INPUT,
  },
  // `results` only switches the copy's route; inkling navigates on its own after Enter.
  skip: ["results"],
  elements: [
    { name: "ink-blot", selector: '[data-glide="mascot"] canvas', mode: "canvas" },
    { name: "search-eyes", selector: `label:has(${SEARCH_INPUT}) canvas`, mode: "canvas" },
  ],
};
