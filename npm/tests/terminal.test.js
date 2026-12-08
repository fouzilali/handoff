'use strict';

// Section 9, Install: the npm route is `npx @handoffmd/cli init`, run by a
// person at a terminal, and it ends with `handoff init` done. So the wrapper
// must end as soon as the binary ends, also at a terminal, and also on the
// first run, the one that downloads the binary.
//
// On Node 26 a wrapper that ended through `process.exit()` after a download
// sometimes never ended: Node's shutdown waited for a V8 worker thread that
// waited for a garbage collection that never came. These tests run the
// wrapper at a pseudo-terminal, through repeated first runs, and count a
// run that does not end in time as a failure.

const assert = require('node:assert/strict');
const { spawn, spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const {
  HOST,
  PATIENCE,
  RUNS_SCRIPTS,
  environment,
  packageCopy,
  releaseJson,
  serve,
  standIns,
  start,
  temporaryFolder,
} = require('./support/kit.js');

/** How many first runs are made. On Node 26.7.0 here, between one in ten and one in two of them hung. */
const RUNS = 20;

/** How long one run may take before it counts as hung: normal runs take about a second. */
const DEADLINE_SECONDS = 30;

/** The size of the stand-in binary. The hang came after downloads of tens of MiB. */
const SIZE = 56 * 1024 * 1024;

/**
 * Runs a command at a new pseudo-terminal, which is its controlling
 * terminal and its standard input, output and error. Prints what it wrote
 * there, and ends with its status, or with 124 when it ran past the limit
 * (then it is killed). Node has no pseudo-terminal of its own, so Python's
 * is used.
 */
const TERMINAL = `
import os, pty, select, sys, time
limit = float(sys.argv[1])
command = sys.argv[2:]
child, terminal = pty.fork()
if child == 0:
    os.execv(command[0], command)
end = time.time() + limit
shown = b""
status = None
while True:
    readable, _, _ = select.select([terminal], [], [], 0.1)
    data = b""
    if readable:
        try:
            data = os.read(terminal, 65536)
        except OSError:
            data = b""
        shown += data
    if status is None:
        done, code = os.waitpid(child, os.WNOHANG)
        if done:
            status = os.waitstatus_to_exitcode(code)
    if status is not None and not data:
        break
    if time.time() > end:
        os.kill(child, 9)
        os.waitpid(child, 0)
        sys.stdout.buffer.write(shown)
        sys.exit(124)
sys.stdout.buffer.write(shown)
sys.exit(status if status >= 0 else 128 - status)
`;

/** True when `python3` can be run here. */
function hasPython() {
  return spawnSync('python3', ['-c', 'import pty'], { stdio: 'ignore' }).status === 0;
}

const options = {
  skip: !RUNS_SCRIPTS && 'the stand-in binaries are shell scripts, and Windows has no pseudo-terminal',
  timeout: RUNS * (DEADLINE_SECONDS + 10) * 1000,
};

/**
 * A stand-in for this machine's file that is about as large as a real
 * binary, and that, like one, takes a moment to end. Both matter: with a
 * small download, or with a binary that ended at once, the hang did not
 * come. It prints its name and its arguments.
 */
function largeStandIn() {
  const script = [
    '#!/bin/sh',
    `# A large stand-in for ${HOST.file}, for the tests of the npm wrapper.`,
    'sleep 0.05',
    `printf 'stand-in %s\\n' '${HOST.file}'`,
    'for argument in "$@"; do printf \'[%s]\\n\' "$argument"; done',
    'exit 0',
    '',
  ].join('\n');
  const line = `#${'-'.repeat(1022)}\n`;
  return Buffer.concat([Buffer.from(script), Buffer.from(line.repeat(Math.ceil(SIZE / line.length)))]);
}

/**
 * Serves `files` from a server in a process of its own, Python's, as the
 * release workflow tries the installers. The hang came after downloads from
 * such a server, which sends more slowly than one in the test's own process.
 * Gives the address the files are served under.
 */
async function serveApart(t, folder, files) {
  const served = path.join(folder, 'served');
  fs.mkdirSync(served);
  for (const [name, body] of files) {
    fs.writeFileSync(path.join(served, name), body);
  }
  const server = spawn('python3', ['-u', '-m', 'http.server', '0', '--bind', '127.0.0.1', '--directory', served], {
    stdio: ['ignore', 'pipe', 'ignore'],
  });
  t.after(() => server.kill());
  const port = await new Promise((resolve, reject) => {
    let said = '';
    server.stdout.on('data', (chunk) => {
      said += chunk;
      const found = /port (\d+)/.exec(said);
      if (found !== null) {
        resolve(found[1]);
      }
    });
    server.on('error', reject);
    server.on('exit', (status) => reject(new Error(`the server ended with status ${status}: ${said}`)));
  });
  return `http://127.0.0.1:${port}`;
}

/** Runs the wrapper of `copy` at a pseudo-terminal, with `home` as its home folder. */
function atTerminal(copy, home, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(
      'python3',
      ['-c', TERMINAL, String(DEADLINE_SECONDS), process.execPath, path.join(copy, 'bin', 'handoff.js'), ...args],
      { env: environment(home), stdio: ['ignore', 'pipe', 'inherit'] },
    );
    const shown = [];
    child.stdout.on('data', (chunk) => shown.push(chunk));
    child.on('error', reject);
    child.on('close', (status) => resolve({ status, shown: Buffer.concat(shown).toString('utf8') }));
  });
}

test('at a terminal, every first run ends as soon as the binary ends', options, async (t) => {
  assert.ok(hasPython(), 'python3 with its pty module is needed to give the wrapper a terminal');
  const folder = temporaryFolder(t);
  const files = standIns();
  files.set(HOST.file, largeStandIn());
  const copy = packageCopy(folder, releaseJson(await serveApart(t, folder, files), files));

  const hung = [];
  for (let run = 0; run < RUNS; run += 1) {
    // A home folder of its own each time, so the cache is empty and the
    // run downloads the binary.
    const home = path.join(folder, `home-${run}`);
    fs.mkdirSync(home);
    const result = await atTerminal(copy, home, ['init', '--handle', 'ada']);
    if (result.status === 124) {
      hung.push(run);
      continue;
    }
    assert.equal(result.status, 0, `run ${run}: ${result.shown}`);
    assert.match(result.shown, new RegExp(`stand-in ${HOST.file}\\r?\\n\\[init\\]\\r?\\n\\[--handle\\]\\r?\\n\\[ada\\]`), `run ${run}`);
    fs.rmSync(home, { recursive: true, force: true });
  }
  assert.deepEqual(hung, [], `these runs did not end within ${DEADLINE_SECONDS} seconds of starting`);
});

test('the wrapper ends without process.exit(), when the binary ends and when the wrapper fails', { skip: options.skip, timeout: PATIENCE }, async (t) => {
  // process.exit() is the way out that could hang (see above), and it is not
  // needed: with the binary ended and nothing left to wait for, Node ends by
  // itself, with the status in process.exitCode. A preloaded module notes
  // every call of process.exit().
  const folder = temporaryFolder(t);
  const files = standIns();
  const server = await serve(t, files);
  const copy = packageCopy(folder, releaseJson(server.base, files));
  const noting = path.join(folder, 'note-exit.js');
  fs.writeFileSync(
    noting,
    "const real = process.exit;\nprocess.exit = function (code) { require('node:fs').writeSync(2, `process.exit(${code})\\n`); return real.call(process, code); };\n",
  );
  const home = path.join(folder, 'home');
  fs.mkdirSync(home);

  for (const status of [0, 3]) {
    // The first of these runs downloads the binary, the second does not.
    const result = await start(path.join(copy, 'bin', 'handoff.js'), ['exit', String(status)], {
      home,
      env: { NODE_OPTIONS: `--require ${noting}` },
    }).ended;
    assert.equal(result.stderr, '', `status ${status}`);
    assert.equal(result.status, status);
    assert.equal(result.signal, null);
  }

  // Nor when the wrapper fails: here, after a download that does not match.
  const wrong = new Map(files);
  wrong.set(HOST.file, Buffer.from('#!/bin/sh\necho not the binary\n'));
  const elsewhere = await serve(t, wrong);
  fs.mkdirSync(path.join(folder, 'refusing'));
  fs.mkdirSync(path.join(folder, 'home-refused'));
  const refusing = packageCopy(path.join(folder, 'refusing'), releaseJson(elsewhere.base, files));
  const result = await start(path.join(refusing, 'bin', 'handoff.js'), ['init'], {
    home: path.join(folder, 'home-refused'),
    env: { NODE_OPTIONS: `--require ${noting}` },
  }).ended;
  assert.match(result.stderr, /^@handoffmd\/cli: the file from .* does not match the checksum[^\n]*\n$/);
  assert.equal(result.status, 1);
  assert.equal(result.stdout, '');
});
