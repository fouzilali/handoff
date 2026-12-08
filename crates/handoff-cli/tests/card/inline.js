// Makes a copy of mock-host.html that holds the handoff card inside it, for
// a browser that will not load one local file into another.
//
//   node inline.js [where to write it]
//
// Without an argument the copy goes to the system's temporary folder. The
// path of the copy is printed: open it in a browser.

"use strict";

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const here = __dirname;
const card = fs.readFileSync(path.join(here, "..", "..", "src", "mcp", "card.html"));
const host = fs.readFileSync(path.join(here, "mock-host.html"), "utf8");
const empty = '<script id="inlined-card" type="text/plain"></script>';
if (host.split(empty).length !== 2) {
  process.stderr.write("mock-host.html does not hold the place for the card\n");
  process.exit(1);
}
const filled = host.replace(
  empty,
  () => `<script id="inlined-card" type="text/plain">${card.toString("base64")}</script>`,
);
const out = path.resolve(process.argv[2] || path.join(os.tmpdir(), "handoff-card-mock-host.html"));
fs.writeFileSync(out, filled);
process.stdout.write(`${out}\n`);
