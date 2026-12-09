// Runs in the app's main world before its scripts (contextIsolation off): installs the
// virtual clock, the film's input director and the element sampler.
const fs = require("node:fs");
const { installMotionPage } = require("./page.js");

const arg = process.argv.find((a) => a.startsWith("--motion-job="));
const job = JSON.parse(fs.readFileSync(arg.slice("--motion-job=".length), "utf8"));
installMotionPage(window, job);
