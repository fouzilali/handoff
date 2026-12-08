'use strict';

// Section 9, Install: `npx @handoffmd/cli init`, and for agent tools
// `npx -y @handoffmd/cli mcp`. These tests are about the package itself:
// what `package.json` says, what npm puts into the published file, and that
// `npx` runs it.

const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const {
  HOST,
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
  standIns,
  temporaryFolder,
} = require('./support/kit.js');

const manifest = JSON.parse(fs.readFileSync(path.join(PACKAGE, 'package.json'), 'utf8'));

/** The scripts npm runs when a package is installed, by itself or as a dependency. */
const INSTALL_SCRIPTS = ['preinstall', 'install', 'postinstall', 'prepublish', 'preprepare', 'prepare', 'postprepare'];

/**
 * Runs npm (or npx) with a home folder and a cache of its own, never the
 * network, and gives `{ status, signal, stdout, stderr }`.
 */
function npm(command, args, { home, cwd, input }) {
  const child = spawn(command, args, {
    cwd,
    env: environment(home, {
      npm_config_cache: path.join(home, 'npm-cache'),
      npm_config_offline: 'true',
      npm_config_update_notifier: 'false',
      npm_config_audit: 'false',
      npm_config_fund: 'false',
    }),
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  const stdout = [];
  const stderr = [];
  child.stdout.on('data', (chunk) => stdout.push(chunk));
  child.stderr.on('data', (chunk) => stderr.push(chunk));
  child.stdin.on('error', () => {});
  child.stdin.end(input === undefined ? '' : input);
  return new Promise((resolve, reject) => {
    child.on('error', reject);
    child.on('close', (status, signal) => {
      resolve({
        status,
        signal,
        stdout: Buffer.concat(stdout).toString('utf8'),
        stderr: Buffer.concat(stderr).toString('utf8'),
      });
    });
  });
}

test('the package has the fixed name and the version of the workspace', () => {
  assert.equal(manifest.name, '@handoffmd/cli');
  const cargo = fs.readFileSync(path.join(PACKAGE, '..', 'Cargo.toml'), 'utf8');
  const workspace = /\[workspace\.package\][^[]*?\nversion = "([^"]+)"/.exec(cargo);
  assert.notEqual(workspace, null, 'Cargo.toml has no [workspace.package] version');
  assert.equal(manifest.version, workspace[1]);
});

test('the one command of the package is handoff, a Node script that can be run', () => {
  assert.deepEqual(manifest.bin, { handoff: 'bin/handoff.js' });
  const script = path.join(PACKAGE, 'bin', 'handoff.js');
  assert.ok(fs.readFileSync(script, 'utf8').startsWith('#!/usr/bin/env node\n'));
  if (process.platform !== 'win32') {
    assert.equal(fs.statSync(script).mode & 0o111, 0o111);
  }
});

// Section 13, Decided: AGPLv3 for the whole repository. The package says so
// in the one field npm reads, with the same SPDX name as every crate of the
// workspace, and the text is the file LICENSE at the root of the repository.
test('the package is under AGPL-3.0-only, as the workspace is (section 13)', () => {
  assert.equal(manifest.license, 'AGPL-3.0-only');
  assert.equal(Object.hasOwn(manifest, 'licenses'), false);

  const cargo = fs.readFileSync(path.join(PACKAGE, '..', 'Cargo.toml'), 'utf8');
  const workspace = /\[workspace\.package\][^[]*?\nlicense = "([^"]+)"/.exec(cargo);
  assert.notEqual(workspace, null, 'Cargo.toml has no [workspace.package] license');
  assert.equal(workspace[1], manifest.license);

  const text = fs.readFileSync(path.join(PACKAGE, '..', 'LICENSE'), 'utf8');
  assert.match(text, /^\s*GNU AFFERO GENERAL PUBLIC LICENSE\r?\n\s*Version 3, 19 November 2007\r?\n/);
});

test('the package needs nothing but Node', () => {
  for (const kind of ['dependencies', 'devDependencies', 'optionalDependencies', 'peerDependencies', 'bundleDependencies', 'bundledDependencies']) {
    assert.equal(manifest[kind], undefined, kind);
  }
  assert.deepEqual(manifest.engines, { node: '>=22' });
  // Nothing the wrapper loads comes from outside Node or the package.
  for (const folder of ['bin', 'lib', 'scripts']) {
    for (const name of fs.readdirSync(path.join(PACKAGE, folder))) {
      const source = fs.readFileSync(path.join(PACKAGE, folder, name), 'utf8');
      for (const [, wanted] of source.matchAll(/require\('([^']+)'\)/g)) {
        assert.match(wanted, /^(node:[a-z_/]+|\.\.?\/[a-z/.-]+\.js)$/, `${folder}/${name} loads ${wanted}`);
      }
      assert.doesNotMatch(source, /\bimport\s*\(|\bimport\s.*from\b/, `${folder}/${name}`);
    }
  }
});

test('npm runs nothing of the package when it installs it', () => {
  for (const name of INSTALL_SCRIPTS) {
    assert.equal(manifest.scripts[name], undefined, name);
  }
  assert.deepEqual(Object.keys(manifest.scripts).sort(), ['prepublishOnly', 'test']);
});

test('the wrapper never touches standard output or Node\'s own streams', () => {
  // Under `handoff mcp` standard output carries the protocol (section 10),
  // and a stream Node has set up for itself behaves differently for the
  // binary that inherits it. So the wrapper writes to file descriptor 2 only.
  for (const folder of ['bin', 'lib']) {
    for (const name of fs.readdirSync(path.join(PACKAGE, folder))) {
      const code = fs
        .readFileSync(path.join(PACKAGE, folder, name), 'utf8')
        .split('\n')
        .filter((line) => !/^\s*(\/\/|\/?\*)/.test(line))
        .join('\n');
      assert.doesNotMatch(code, /\bconsole\b|process\.(stdout|stderr|stdin)\b/, `${folder}/${name}`);
      assert.doesNotMatch(code, /writeSync\(\s*[013-9]/, `${folder}/${name}`);
    }
  }
});

/** On Windows npm is a command file, which Node does not start as a program. */
const HAS_NPM_PROGRAM = process.platform !== 'win32';

test('the published file holds the wrapper and release.json, and nothing else', { skip: !HAS_NPM_PROGRAM && 'npm is a command file on Windows, and the list is the same everywhere', timeout: PATIENCE }, async (t) => {
  const folder = temporaryFolder(t);
  // With what is in the repository beside the published files: the release
  // step and the tests.
  const copy = packageCopy(folder, releaseJson('https://downloads.example.test/v0.1.0', standIns()), { scripts: true });
  fs.cpSync(path.join(PACKAGE, 'tests'), path.join(copy, 'tests'), { recursive: true });

  const packed = await npm('npm', ['pack', '--json', '--pack-destination', folder], { home: folder, cwd: copy });

  assert.equal(packed.status, 0, packed.stderr);
  const [{ files, name, version }] = JSON.parse(packed.stdout);
  assert.equal(name, '@handoffmd/cli');
  assert.equal(version, VERSION);
  assert.deepEqual(files.map((file) => file.path).sort(), [
    'bin/handoff.js',
    'lib/cache.js',
    'lib/download.js',
    'lib/failure.js',
    'lib/main.js',
    'lib/platform.js',
    'lib/release.js',
    'lib/run.js',
    'package.json',
    'release.json',
  ]);
  const command = files.find((file) => file.path === 'bin/handoff.js');
  assert.equal(command.mode & 0o111, 0o111);
});

test('npx runs the packed package: arguments, exit status, and a clean standard output for mcp', { skip: !RUNS_SCRIPTS && 'the stand-in binaries are shell scripts', timeout: PATIENCE }, async (t) => {
  const folder = temporaryFolder(t);
  const files = standIns();
  const server = await serve(t, files);
  const copy = packageCopy(folder, releaseJson(server.base, files));
  const home = path.join(folder, 'home');
  fs.mkdirSync(home);

  const packed = await npm('npm', ['pack', '--json', '--pack-destination', folder], { home, cwd: copy });
  assert.equal(packed.status, 0, packed.stderr);
  // `file:` makes npx take the path for a package and not for a command.
  const tarball = `file:${path.join(folder, JSON.parse(packed.stdout)[0].filename)}`;

  // What section 9 writes as `npx @handoffmd/cli init`, with the package
  // taken from the file and not from the registry.
  const init = await npm('npx', ['--yes', tarball, 'args', 'init', '--handle', 'ada'], { home, cwd: home });
  assert.equal(init.stdout, `stand-in ${HOST.file}\n[init]\n[--handle]\n[ada]\n`, init.stderr);
  assert.equal(init.status, 0);

  // `npx -y @handoffmd/cli mcp`: the answer of the binary and not a byte more.
  const asked = '{"jsonrpc":"2.0","id":1,"method":"initialize"}';
  const mcp = await npm('npx', ['-y', tarball, 'mcp'], { home, cwd: home, input: `${asked}\n` });
  assert.equal(mcp.stdout, `{"jsonrpc":"2.0","id":1,"result":{"heard":${asked}}}\n`, mcp.stderr);
  assert.equal(mcp.status, 0);

  const failed = await npm('npx', ['-y', tarball, 'exit', '3'], { home, cwd: home });
  assert.equal(failed.status, 3);
  assert.equal(failed.stdout, '');

  // One download for the three runs, kept in the wrapper's own cache.
  assert.deepEqual(server.requests, [`/${HOST.file}`]);
  assert.deepEqual(filesUnder(cacheOf(home)), [`${VERSION}/${HOST.triple}/${HOST.binary}`]);
});
