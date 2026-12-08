'use strict';

// What the tests of the npm wrapper share: temporary folders, stand-in
// binaries, a server on 127.0.0.1, and a copy of the package that a release
// has filled in.
//
// No test touches the real home folder or a host other than 127.0.0.1.

const { spawn } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');

const { RELEASE_FILES, targetFor } = require('../../lib/platform.js');

/** The folder of the package under test. */
const PACKAGE = path.join(__dirname, '..', '..');

/** The version in the package's `package.json`. */
const VERSION = JSON.parse(fs.readFileSync(path.join(PACKAGE, 'package.json'), 'utf8')).version;

/**
 * The build of the machine the tests run on. There is none for Windows in v1
 * (section 9, Install), so there the tests that only download and check a
 * file do so with the build for Linux on x86-64, and the ones that run a
 * binary are skipped (`RUNS_SCRIPTS`).
 */
const HOST = process.platform === 'win32' ? targetFor('linux', 'x64') : targetFor(process.platform, process.arch);

/** How long a test may take on a busy machine before it counts as hung. */
const PATIENCE = 120_000;

/** True where the stand-in binaries, which are shell scripts, can run. */
const RUNS_SCRIPTS = process.platform !== 'win32';

/** True when the tests run as root, whom no mode keeps from reading a file. */
const IS_ROOT = typeof process.getuid === 'function' && process.getuid() === 0;

/** A new folder that is removed when the test ends. */
function temporaryFolder(t) {
  const folder = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'handoffmd-cli-'));
  t.after(() => fs.rmSync(folder, { recursive: true, force: true }));
  return folder;
}

/**
 * A stand-in for the release file `name`: a shell script that does what its
 * first argument says. Each file's text names the file, so no two are alike.
 */
function standIn(name) {
  return Buffer.from(
    [
      '#!/bin/sh',
      `# A stand-in for ${name}, for the tests of the npm wrapper.`,
      'case "$1" in',
      '  args)',
      '    shift',
      `    printf 'stand-in %s\\n' '${name}'`,
      '    for argument in "$@"; do printf \'[%s]\\n\' "$argument"; done',
      '    ;;',
      '  cat) cat ;;',
      '  exit) exit "$2" ;;',
      '  mcp)',
      '    IFS= read -r line',
      '    printf \'{"jsonrpc":"2.0","id":1,"result":{"heard":%s}}\\n\' "$line"',
      '    ;;',
      '  trap)',
      '    caught=$2',
      '    trap \'printf "caught %s\\n" "$caught"; exit 7\' "$caught"',
      "    printf 'ready\\n'",
      '    # Long enough for any test, and not for ever when a test goes wrong.',
      '    turns=0',
      '    while [ "$turns" -lt 3000 ]; do sleep 0.1; turns=$((turns + 1)); done',
      '    exit 9',
      '    ;;',
      '  die) kill -s "$2" $$ ;;',
      '  where) printf \'%s\\n%s\\n\' "$HANDOFF_HOME" "$(pwd)" ;;',
      `  *) printf 'stand-in %s\\n' '${name}' ;;`,
      'esac',
      '',
    ].join('\n'),
  );
}

/** A stand-in for each of the four release files, by file name. */
function standIns() {
  return new Map(RELEASE_FILES.map((name) => [name, standIn(name)]));
}

/** The SHA-256 of some bytes, in lower-case hex. */
function sha256(bytes) {
  return crypto.createHash('sha256').update(bytes).digest('hex');
}

/**
 * Starts a server on 127.0.0.1 that serves `files` by name and notes the
 * path of every request. `answer(request, response)` may answer a request
 * itself: it returns true when it did.
 */
async function serve(t, files, answer) {
  const requests = [];
  const server = http.createServer((request, response) => {
    requests.push(request.url);
    if (answer !== undefined && answer(request, response) === true) {
      return;
    }
    const body = files.get(request.url.split('?')[0].slice(1));
    if (body === undefined) {
      response.writeHead(404).end('no such file\n');
      return;
    }
    response.writeHead(200, { 'content-length': body.length }).end(body);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  let closed = false;
  const close = () =>
    new Promise((resolve) => {
      if (closed) {
        resolve();
        return;
      }
      closed = true;
      server.close(resolve);
      server.closeAllConnections();
    });
  t.after(close);
  const { port } = server.address();
  return { base: `http://127.0.0.1:${port}`, port, requests, close };
}

/** The text of `release.json` for a download place and the files it serves. */
function releaseJson(base, files, version = VERSION) {
  const checksums = {};
  for (const [name, body] of files) {
    checksums[name] = sha256(body);
  }
  return `${JSON.stringify({ version, download_base: base, sha256: checksums }, null, 2)}\n`;
}

/**
 * Makes a copy of the package in `folder`, as a release would publish it:
 * the same `bin` and `lib`, and a `release.json` with the given text. With
 * `scripts`, the copy also holds the release step, which is not published.
 */
function packageCopy(folder, release, { scripts = false } = {}) {
  const copy = path.join(folder, 'package');
  fs.mkdirSync(copy);
  for (const part of scripts ? ['bin', 'lib', 'scripts'] : ['bin', 'lib']) {
    fs.cpSync(path.join(PACKAGE, part), path.join(copy, part), { recursive: true });
  }
  fs.copyFileSync(path.join(PACKAGE, 'package.json'), path.join(copy, 'package.json'));
  fs.writeFileSync(path.join(copy, 'release.json'), release);
  return copy;
}

/** The environment of a wrapper whose home folder is `home`. */
function environment(home, extra = {}) {
  return { PATH: process.env.PATH, HOME: home, USERPROFILE: home, ...extra };
}

/** Where a wrapper whose home folder is `home` keeps its binaries. */
function cacheOf(home) {
  return require('../../lib/cache.js').cacheRoot(process.platform, {}, home);
}

/**
 * Starts `node <script> <args>` and gives the process with a promise of how
 * it ended: `{ status, signal, stdout, stderr, bytes }`. Both outputs are
 * text, and `bytes` is the standard output as it was written.
 */
function start(script, args, { home, input, env, cwd } = {}) {
  const child = spawn(process.execPath, [script, ...args], {
    cwd,
    env: environment(home, env),
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  const stdout = [];
  const stderr = [];
  child.stdout.on('data', (chunk) => stdout.push(chunk));
  child.stderr.on('data', (chunk) => stderr.push(chunk));
  // The wrapper may end before it reads what it is sent.
  child.stdin.on('error', () => {});
  if (input !== null) {
    child.stdin.end(input === undefined ? '' : input);
  }
  const ended = new Promise((resolve, reject) => {
    child.on('error', reject);
    child.on('close', (status, signal) => {
      resolve({
        status,
        signal,
        stdout: Buffer.concat(stdout).toString('utf8'),
        stderr: Buffer.concat(stderr).toString('utf8'),
        bytes: Buffer.concat(stdout),
      });
    });
  });
  return { child, ended, stdout };
}

/** Runs the wrapper of the package copy `copy` to its end. */
function wrapper(copy, args, options) {
  return start(path.join(copy, 'bin', 'handoff.js'), args, options).ended;
}

/** Waits until the process has written `text` to its standard output. */
function written(run, text) {
  return new Promise((resolve, reject) => {
    const look = () => {
      if (Buffer.concat(run.stdout).toString('utf8').includes(text)) {
        run.child.stdout.removeListener('data', look);
        resolve();
      }
    };
    run.child.stdout.on('data', look);
    run.ended.then(() => reject(new Error(`the process ended before it wrote ${text}`)), reject);
    look();
  });
}

/** Every file under `folder`, as paths relative to it. A missing folder holds none. */
function filesUnder(folder) {
  const found = [];
  const walk = (at, prefix) => {
    let entries;
    try {
      entries = fs.readdirSync(at, { withFileTypes: true });
    } catch (error) {
      if (error.code === 'ENOENT') {
        return;
      }
      throw error;
    }
    for (const entry of entries) {
      const name = prefix === '' ? entry.name : `${prefix}/${entry.name}`;
      if (entry.isDirectory()) {
        walk(path.join(at, entry.name), name);
      } else {
        found.push(name);
      }
    }
  };
  walk(folder, '');
  return found.sort();
}

module.exports = {
  HOST,
  IS_ROOT,
  PACKAGE,
  PATIENCE,
  RUNS_SCRIPTS,
  VERSION,
  cacheOf,
  environment,
  filesUnder,
  packageCopy,
  releaseJson,
  serve,
  sha256,
  standIn,
  standIns,
  start,
  temporaryFolder,
  wrapper,
  written,
};
