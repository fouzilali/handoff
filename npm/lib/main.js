'use strict';

// Section 9, Install: "The package is a thin wrapper that downloads the
// binary for the platform, verifies its SHA-256 checksum and runs
// `handoff init`."
//
// The wrapper runs the binary with whatever arguments it was given:
// `npx @handoffmd/cli init` runs `handoff init`, and
// `npx -y @handoffmd/cli mcp` runs `handoff mcp`.

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const tty = require('node:tty');

const { cacheRoot, ensureBinary } = require('./cache.js');
const { targetFor } = require('./platform.js');
const { readRelease } = require('./release.js');
const { end, run } = require('./run.js');

/** The status the wrapper ends with when it could not run the binary. */
const FAILED = 1;

/**
 * Writes one line to standard error.
 *
 * The wrapper writes with the file descriptor and never through
 * `process.stderr`, `process.stdout` or `console`. Those would set the
 * streams up for Node's own use, which changes how a pipe behaves for the
 * binary that inherits it. Standard output is never written to at all: under
 * `handoff mcp` it carries the protocol (section 10).
 */
function tell(text) {
  try {
    fs.writeSync(2, `@handoffmd/cli: ${text}\n`);
  } catch {
    // When standard error cannot be written to, there is nobody to tell.
  }
}

/** Says what is going on, but only to a person: when standard error is a terminal. */
function announce(text) {
  if (tty.isatty(2)) {
    tell(text);
  }
}

/** Says why the binary was not run, and ends the wrapper (see `end`). */
function fail(error) {
  tell(error instanceof Error ? error.message : String(error));
  end(FAILED);
}

/**
 * Finds or downloads the verified binary for this machine, and runs it with
 * `args`. The wrapper then ends as the binary ends.
 *
 * `root` is the folder of the package, which holds `package.json` and
 * `release.json`.
 */
async function main(root, args) {
  try {
    // First of all, before the package's checksums are read and before
    // anything is downloaded: on Windows, and on any other platform without
    // a release build, the wrapper says so here and stops (section 9).
    const target = targetFor(process.platform, process.arch);
    const binary = await ensureBinary({
      target,
      release: readRelease(root),
      root: cacheRoot(process.platform, process.env, os.homedir()),
      announce,
    });
    run(binary, args, fail);
  } catch (error) {
    fail(error);
  }
}

module.exports = { main, packageRoot: path.join(__dirname, '..') };
