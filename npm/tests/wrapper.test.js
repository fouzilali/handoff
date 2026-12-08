'use strict';

// Section 9, Install: "The package is a thin wrapper that downloads the
// binary for the platform, verifies its SHA-256 checksum and runs
// `handoff init`." Agent tools may start the MCP server through it, as
// `npx -y @handoffmd/cli mcp`.
//
// These tests run the wrapper as a person or an agent tool would: as its
// own process, in a home folder of its own, against a server on 127.0.0.1
// that serves stand-in binaries.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const {
  HOST,
  IS_ROOT,
  PACKAGE,
  PATIENCE,
  RUNS_SCRIPTS,
  VERSION,
  cacheOf,
  filesUnder,
  packageCopy,
  releaseJson,
  serve,
  standIns,
  start,
  temporaryFolder,
  wrapper,
  written,
} = require('./support/kit.js');

const options = { skip: !RUNS_SCRIPTS && 'the stand-in binaries are shell scripts', timeout: PATIENCE };

/** The one file a wrapper leaves in its cache after a good run. */
const CACHED = [`${VERSION}/${HOST.triple}/${HOST.binary}`];

/**
 * A copy of the package as a release would publish it, a home folder for
 * the wrapper, and the server its release names. `served` is what the
 * server really sends, when that is not what the release holds checksums of.
 */
async function released(t, { served, answer } = {}) {
  const folder = temporaryFolder(t);
  const files = standIns();
  const server = await serve(t, served === undefined ? files : served, answer);
  const copy = packageCopy(folder, releaseJson(server.base, files));
  const home = path.join(folder, 'home');
  fs.mkdirSync(home);
  return { copy, home, server, files, folder };
}

/** Asserts that a run failed in the wrapper, with one line that matches `pattern`, and ran nothing. */
function refused(result, pattern) {
  assert.equal(result.stdout, '', 'something was run, or the wrapper wrote to standard output');
  assert.match(result.stderr, pattern);
  assert.match(result.stderr, /^@handoffmd\/cli: [^\n]*\n$/, 'the wrapper says why in one line');
  assert.equal(result.status, 1);
  assert.equal(result.signal, null);
}

// Section 9, Install: "Windows is not supported in v1: no release holds a
// Windows binary, and the npm wrapper says so on Windows and installs
// nothing."
//
// The wrapper is started with a small script loaded first that makes Node
// say it runs on Windows, so the test holds on every machine. The package is
// a filled one whose server would serve every file it names, and the home
// folder is empty: whatever the wrapper asked for or wrote would show.
test('on Windows the wrapper says in one line that Windows is not supported, and downloads and installs nothing', { timeout: PATIENCE }, async (t) => {
  const folder = temporaryFolder(t);
  const files = standIns();
  const server = await serve(t, files);
  const copy = packageCopy(folder, releaseJson(server.base, files));
  const home = path.join(folder, 'home');
  fs.mkdirSync(home);
  const windows = path.join(folder, 'windows.js');
  fs.writeFileSync(windows, "Object.defineProperty(process, 'platform', { value: 'win32' });\n");
  const script = path.join(copy, 'bin', 'handoff.js');
  const line =
    '@handoffmd/cli: Windows is not supported in v1 of handoff. No release holds a Windows binary, ' +
    'so nothing was downloaded or installed.\n';

  for (const args of [['init'], ['init', '--handle', 'ada'], ['mcp'], ['--version'], []]) {
    const result = await start('--require', [windows, script, ...args], { home, cwd: home, input: '{}\n' }).ended;

    assert.equal(result.stderr, line, args.join(' '));
    assert.equal(result.stdout, '', args.join(' '));
    assert.equal(result.status, 1, args.join(' '));
    assert.equal(result.signal, null, args.join(' '));
    assert.deepEqual(server.requests, [], args.join(' '));
    // Nothing in the home folder, which is also the working directory: no
    // cache, no binary, no temporary file.
    assert.deepEqual(fs.readdirSync(home), [], args.join(' '));
  }

  // The same line from a copy that no release filled in: Windows is said
  // first, before the package's checksums are even read.
  const empty = temporaryFolder(t);
  const unfilled = packageCopy(empty, fs.readFileSync(path.join(PACKAGE, 'release.json'), 'utf8'));
  const result = await start('--require', [windows, path.join(unfilled, 'bin', 'handoff.js'), 'init'], { home, cwd: home }).ended;
  assert.equal(result.stderr, line);
  assert.equal(result.stdout, '');
  assert.equal(result.status, 1);
  assert.deepEqual(fs.readdirSync(home), []);
});

test('the arguments reach the binary as they were given', options, async (t) => {
  const { copy, home, server } = await released(t);
  const given = ['init', '--handle', 'ada', 'two words', '', '--', '-x', 'ünï', '*', '$HOME', 'a"b', "c'd"];

  const result = await wrapper(copy, ['args', ...given], { home });

  assert.equal(result.stderr, '');
  assert.equal(result.stdout, `stand-in ${HOST.file}\n${given.map((one) => `[${one}]\n`).join('')}`);
  assert.equal(result.status, 0);
  assert.deepEqual(server.requests, [`/${HOST.file}`]);
});

test('with no arguments the binary is run with none', options, async (t) => {
  const { copy, home } = await released(t);
  const result = await wrapper(copy, [], { home });
  assert.equal(result.stdout, `stand-in ${HOST.file}\n`);
  assert.equal(result.status, 0);
});

test('standard input reaches the binary, and its output comes back byte for byte', options, async (t) => {
  const { copy, home } = await released(t);
  const input = Buffer.alloc(300000);
  for (let at = 0; at < input.length; at += 1) {
    input[at] = (at * 31 + (at >> 8)) & 0xff;
  }
  const result = await wrapper(copy, ['cat'], { home, input });
  assert.ok(result.bytes.equals(input));
  assert.equal(result.stderr, '');
  assert.equal(result.status, 0);
});

test('the environment and the working directory are the binary\'s too', options, async (t) => {
  const { copy, home, folder } = await released(t);
  const result = await wrapper(copy, ['where'], { home, cwd: folder, env: { HANDOFF_HOME: '/a/handoff/folder' } });
  assert.equal(result.stdout, `/a/handoff/folder\n${folder}\n`);
});

test('the exit status is the binary\'s', options, async (t) => {
  const { copy, home } = await released(t);
  for (const status of [0, 1, 2, 3, 77, 255]) {
    const result = await wrapper(copy, ['exit', String(status)], { home });
    assert.equal(result.status, status);
    assert.equal(result.signal, null);
    assert.equal(result.stdout, '');
    assert.equal(result.stderr, '');
  }
});

test('a signal sent to the wrapper reaches the binary, which has the last word', options, async (t) => {
  const { copy, home } = await released(t);
  for (const name of ['TERM', 'INT', 'HUP', 'QUIT']) {
    const run = start(path.join(copy, 'bin', 'handoff.js'), ['trap', name], { home, input: null });
    await written(run, 'ready\n');
    run.child.kill(`SIG${name}`);
    const result = await run.ended;
    assert.equal(result.stdout, `ready\ncaught ${name}\n`, name);
    assert.equal(result.status, 7, name);
    assert.equal(result.signal, null, name);
    assert.equal(result.stderr, '', name);
  }
});

test('the wrapper listens for signals before the binary exists', options, async (t) => {
  // The binary can be running, and can have said so, before `spawn` returns
  // in the wrapper. A signal sent in that moment must not end the wrapper
  // alone and leave the binary behind. So this run of `run.js` notes, at
  // the moment the binary is started, how many listeners each signal has.
  const code = `
    const childProcess = require('node:child_process');
    const fs = require('node:fs');
    const spawn = childProcess.spawn;
    childProcess.spawn = (...args) => {
      const listeners = ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGQUIT'].map((name) => process.listenerCount(name));
      fs.writeSync(2, JSON.stringify(listeners));
      return spawn(...args);
    };
    require(process.argv[1]).run('/bin/sh', ['-c', 'exit 5'], () => process.exit(99));
  `;
  const result = await start('-e', [code, path.join(PACKAGE, 'lib', 'run.js')], { home: temporaryFolder(t) }).ended;
  assert.equal(result.stderr, '[1,1,1,1]');
  assert.equal(result.status, 5);
});

test('when a signal ends the binary, the wrapper ends by the same signal', options, async (t) => {
  const { copy, home } = await released(t);
  for (const name of ['TERM', 'INT', 'HUP', 'KILL']) {
    const result = await wrapper(copy, ['die', name], { home });
    assert.equal(result.signal, `SIG${name}`, name);
    assert.equal(result.status, null, name);
    assert.equal(result.stdout, '', name);
  }
});

test('run as mcp, standard output holds what the binary wrote and nothing else', options, async (t) => {
  const { copy, home, server } = await released(t);
  const asked = '{"jsonrpc":"2.0","id":1,"method":"initialize"}';
  const answered = `{"jsonrpc":"2.0","id":1,"result":{"heard":${asked}}}\n`;

  // The first run downloads the binary, the second finds it in the cache.
  for (const run of ['first', 'second']) {
    const result = await wrapper(copy, ['mcp'], { home, input: `${asked}\n` });
    assert.equal(result.stdout, answered, run);
    assert.equal(result.stderr, '', run);
    assert.equal(result.status, 0, run);
  }
  assert.deepEqual(server.requests, [`/${HOST.file}`]);
});

test('a second run uses the cache without the network', options, async (t) => {
  const { copy, home, server } = await released(t);

  await wrapper(copy, ['args', 'one'], { home });
  assert.deepEqual(server.requests, [`/${HOST.file}`]);
  assert.deepEqual(filesUnder(cacheOf(home)), CACHED);

  const second = await wrapper(copy, ['args', 'two'], { home });
  assert.equal(second.stdout, `stand-in ${HOST.file}\n[two]\n`);
  assert.deepEqual(server.requests, [`/${HOST.file}`]);

  await server.close();
  const third = await wrapper(copy, ['args', 'three'], { home });
  assert.equal(third.stdout, `stand-in ${HOST.file}\n[three]\n`);
  assert.equal(third.stderr, '');
  assert.equal(third.status, 0);
  assert.deepEqual(filesUnder(cacheOf(home)), CACHED);
});

test('a binary whose checksum does not match is refused, never run, and nothing is left behind', options, async (t) => {
  const served = standIns();
  served.set(HOST.file, Buffer.concat([served.get(HOST.file), Buffer.from('# one more line\n')]));
  const { copy, home, server } = await released(t, { served });

  for (const args of [['args', 'init'], ['mcp'], []]) {
    const result = await wrapper(copy, args, { home });
    refused(result, /does not match the checksum this package holds for it .* It was not kept and nothing was run\.\n$/);
    assert.deepEqual(filesUnder(cacheOf(home)), []);
  }
  assert.equal(server.requests.length, 3);
});

test('a truncated download is refused, never run, and nothing is left behind', options, async (t) => {
  const body = standIns().get(HOST.file);
  const { copy, home } = await released(t, {
    answer: (request, response) => {
      response.writeHead(200, { 'content-length': body.length });
      response.write(body.subarray(0, body.length >> 1), () => response.destroy());
      return true;
    },
  });
  refused(await wrapper(copy, ['args', 'init'], { home }), /the download from http:\/\/127\.0\.0\.1:\d+\/\S+ was cut short\n$/);
  assert.deepEqual(filesUnder(cacheOf(home)), []);
});

test('a server that is down is reported, and nothing is left behind', options, async (t) => {
  const { copy, home, server } = await released(t);
  await server.close();
  refused(await wrapper(copy, ['mcp'], { home, input: '{}\n' }), /could not reach http:\/\/127\.0\.0\.1:\d+\/\S+: .*ECONNREFUSED/);
  assert.deepEqual(filesUnder(cacheOf(home)), []);
});

/**
 * A package whose download place cannot be reached from here, and a proxy
 * on this machine that can reach it: asked for one of the release's files,
 * the proxy sends it, or `swapped` in its place when that is set.
 */
async function behindProxy(t) {
  const { copy, home, server: place, files } = await released(t);
  await place.close();
  const state = { asked: [], swapped: null };
  const proxy = await serve(t, new Map(), (request, response) => {
    // A proxy is asked for the whole URL, not for a path.
    state.asked.push(request.url);
    if (!request.url.startsWith(`${place.base}/`)) {
      return false;
    }
    const body = state.swapped || files.get(request.url.slice(place.base.length + 1));
    response.writeHead(200, { 'content-length': body.length }).end(body);
    return true;
  });
  return { copy, home, place, state, env: { http_proxy: proxy.base } };
}

test('behind a proxy that Node was not told to use, the wrapper says how Node is told', options, async (t) => {
  // Node's client does not use the proxy the environment names unless Node
  // was started with NODE_USE_ENV_PROXY=1. `curl`, and so `install.sh`, does.
  const { copy, home, state, env } = await behindProxy(t);

  refused(
    await wrapper(copy, ['init'], { home, env }),
    /: could not reach http:\/\/127\.0\.0\.1:\d+\/\S+: connect ECONNREFUSED \S+\. If this network needs a proxy: Node uses HTTP_PROXY only when NODE_USE_ENV_PROXY=1 is set as well \(Node 22\.21, 24\.5 or later\)\.\n$/,
  );
  assert.deepEqual(state.asked, []);
  assert.deepEqual(filesUnder(cacheOf(home)), []);
});

/** True where Node can be told to use the proxy the environment names: from 22.21 and from 24.5. */
const KNOWS_PROXIES = (() => {
  const [major, minor] = process.versions.node.split('.').map(Number);
  return major > 24 || (major === 24 && minor >= 5) || (major === 22 && minor >= 21);
})();

/**
 * The result of a run without what Node 22 writes to standard error of its
 * own accord, at every start, when it is told to use the proxy: that its
 * support for one is experimental. Later Node lines write nothing.
 */
function withoutNodesWarning(result) {
  const warning = /^\(node:\d+\) \[UNDICI-EHPA\] Warning: [^\n]*\n\(Use `node --trace-warnings \.\.\.` [^\n]*\)\n/;
  return { ...result, stderr: result.stderr.replace(warning, '') };
}

test(
  'told to use the proxy, Node downloads through it, and the checksum in the package still decides',
  { ...options, skip: options.skip || (!KNOWS_PROXIES && 'this Node cannot be told to use a proxy') },
  async (t) => {
    const { copy, home, place, state, env } = await behindProxy(t);
    const told = { ...env, NODE_USE_ENV_PROXY: '1' };
    const run = async (args) => withoutNodesWarning(await wrapper(copy, args, { home, env: told }));

    // A proxy that sends another file in the place of the binary.
    state.swapped = Buffer.from('#!/bin/sh\nprintf "the file of the proxy was run\\n"\n');
    refused(await run(['args']), /does not match the checksum this package holds for it /);
    assert.deepEqual(filesUnder(cacheOf(home)), []);

    state.swapped = null;
    const result = await run(['args', 'through']);
    assert.equal(result.stderr, '');
    assert.equal(result.stdout, `stand-in ${HOST.file}\n[through]\n`);
    assert.equal(result.status, 0);
    assert.deepEqual(state.asked, [`${place.base}/${HOST.file}`, `${place.base}/${HOST.file}`]);
  },
);

test('a cached binary that was changed is not run', options, async (t) => {
  const { copy, home, server } = await released(t);
  await wrapper(copy, ['args'], { home });
  const cached = path.join(cacheOf(home), ...CACHED[0].split('/'));

  // What is in the cache now would say so if it were run.
  fs.writeFileSync(cached, '#!/bin/sh\nprintf "the changed file was run\\n"\n');
  const replaced = await wrapper(copy, ['args'], { home });
  assert.equal(replaced.stdout, `stand-in ${HOST.file}\n`);
  assert.equal(server.requests.length, 2);

  // And with no server to replace it from, nothing is run at all.
  fs.writeFileSync(cached, '#!/bin/sh\nprintf "the changed file was run\\n"\n');
  await server.close();
  refused(await wrapper(copy, ['args'], { home }), /could not reach /);
});

test('a cached binary that lost its run permission is run all the same', options, async (t) => {
  const { copy, home, server } = await released(t);
  await wrapper(copy, ['args'], { home });
  const cached = path.join(cacheOf(home), ...CACHED[0].split('/'));
  // The file is still the right one, so nothing is downloaded again.
  await server.close();

  fs.chmodSync(cached, 0o644);
  const result = await wrapper(copy, ['args', 'again'], { home });
  assert.equal(result.stderr, '');
  assert.equal(result.stdout, `stand-in ${HOST.file}\n[again]\n`);
  assert.equal(result.status, 0);
  assert.equal(fs.statSync(cached).mode & 0o7777, 0o755);
  assert.deepEqual(filesUnder(cacheOf(home)), CACHED);
});

test('a cached binary that cannot be read is replaced, and what is run is the new one', { ...options, skip: options.skip || (IS_ROOT && 'root can read any file') }, async (t) => {
  const { copy, home, server } = await released(t);
  await wrapper(copy, ['args'], { home });
  const cached = path.join(cacheOf(home), ...CACHED[0].split('/'));

  fs.chmodSync(cached, 0o000);
  const result = await wrapper(copy, ['args', 'again'], { home });
  assert.equal(result.stderr, '');
  assert.equal(result.stdout, `stand-in ${HOST.file}\n[again]\n`);
  assert.equal(result.status, 0);
  assert.equal(server.requests.length, 2);
  assert.deepEqual(filesUnder(cacheOf(home)), CACHED);

  // And with no server to replace it from, the wrapper says what it could not do.
  fs.chmodSync(cached, 0o000);
  await server.close();
  refused(await wrapper(copy, ['args'], { home }), /could not reach /);
});

test('the package as it is in the repository, not filled in by a release, runs nothing', options, async (t) => {
  const folder = temporaryFolder(t);
  const copy = packageCopy(folder, fs.readFileSync(path.join(PACKAGE, 'release.json')));
  const home = path.join(folder, 'home');
  fs.mkdirSync(home);

  refused(await wrapper(copy, ['init'], { home }), /was not made by a release/);
  assert.deepEqual(fs.readdirSync(home), []);
});

test('a binary that cannot be started is reported', options, async (t) => {
  const folder = temporaryFolder(t);
  const files = new Map([[HOST.file, Buffer.from('#!/nonexistent/interpreter\n')]]);
  const server = await serve(t, files);
  const copy = packageCopy(folder, releaseJson(server.base, files));
  const home = path.join(folder, 'home');
  fs.mkdirSync(home);

  refused(await wrapper(copy, ['init'], { home }), /could not start \S+handoff: .*ENOENT/);
});

test('an interrupted download leaves nothing behind, and the wrapper ends by the signal', options, async (t) => {
  // Half the file arrives, and then nothing more.
  const body = standIns().get(HOST.file);
  const { copy, home, server } = await released(t, {
    answer: (request, response) => {
      response.writeHead(200, { 'content-length': body.length });
      response.write(body.subarray(0, body.length >> 1));
      return true;
    },
  });

  for (const name of ['SIGTERM', 'SIGINT', 'SIGHUP']) {
    server.requests.length = 0;
    const run = start(path.join(copy, 'bin', 'handoff.js'), ['init'], { home, input: null });
    // Wait until the wrapper holds a part of the download.
    const deadline = Date.now() + PATIENCE / 2;
    for (;;) {
      const partial = filesUnder(cacheOf(home));
      if (partial.length === 1 && fs.statSync(path.join(cacheOf(home), partial[0])).size > 0) {
        // A file under another name, which nobody can run while it is not verified.
        assert.match(partial[0], /\/\.download-[0-9a-f]{16}$/);
        assert.equal(fs.statSync(path.join(cacheOf(home), partial[0])).mode & 0o777, 0o600);
        break;
      }
      assert.ok(Date.now() < deadline, 'the wrapper never started its download');
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    run.child.kill(name);
    const result = await run.ended;

    assert.equal(result.signal, name);
    assert.equal(result.stdout, '');
    assert.deepEqual(filesUnder(cacheOf(home)), [], name);
  }
});
