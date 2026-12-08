'use strict';

// Section 9, Install: each release publishes checksums. `fill-release.js` is
// the step that puts them, and the place the files are served from, into
// the package before it is published.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const { RELEASE_FILES } = require('../lib/platform.js');
const {
  HOST,
  PACKAGE,
  PATIENCE,
  RUNS_SCRIPTS,
  VERSION,
  packageCopy,
  serve,
  sha256,
  standIns,
  start,
  temporaryFolder,
  wrapper,
} = require('./support/kit.js');

/** The `release.json` of the repository: not filled in. */
const TEMPLATE = fs.readFileSync(path.join(PACKAGE, 'release.json'), 'utf8');

/** A checksum file as `sha256sum` writes it for `files`. */
function checksumFile(files) {
  return [...files].map(([name, body]) => `${sha256(body)}  ${name}\n`).join('');
}

/** A package copy that is not filled in, and a way to run its `fill-release.js`. */
function unfilled(t) {
  const folder = temporaryFolder(t);
  const copy = packageCopy(folder, TEMPLATE, { scripts: true });
  const fill = (...args) =>
    start(path.join(copy, 'scripts', 'fill-release.js'), args, { home: folder, cwd: folder }).ended;
  const written = () => fs.readFileSync(path.join(copy, 'release.json'), 'utf8');
  const sums = (text) => {
    const file = path.join(folder, 'SHA256SUMS');
    fs.writeFileSync(file, text);
    return file;
  };
  return { folder, copy, fill, written, sums };
}

test('the repository\'s release.json is the one that is not filled in', () => {
  assert.deepEqual(JSON.parse(TEMPLATE), { version: '', download_base: '', sha256: {} });
});

test('a release fills in the download place and the four checksums', { timeout: PATIENCE }, async (t) => {
  const { fill, written, sums } = unfilled(t);
  const files = standIns();
  const base = 'https://downloads.example.test/handoff/v0.1.0';

  const result = await fill('--download-base', base, '--checksums', sums(checksumFile(files)));

  assert.equal(result.stderr, '');
  assert.equal(result.status, 0);
  const expected = {};
  for (const name of RELEASE_FILES) {
    expected[name] = sha256(files.get(name));
  }
  assert.deepEqual(JSON.parse(written()), { version: VERSION, download_base: base, sha256: expected });
  assert.ok(written().endsWith('}\n'));
});

test('the checksum file may be written as sha256sum and shasum write it', { timeout: PATIENCE }, async (t) => {
  const { fill, written, sums } = unfilled(t);
  const files = standIns();
  const [one, two, three, four] = RELEASE_FILES;
  assert.equal(RELEASE_FILES.length, 4);
  const text = [
    `${sha256(files.get(one))}  ${one}`,
    // Binary mode, a folder in front, upper case and a tab.
    `${sha256(files.get(two))} *${two}`,
    `${sha256(files.get(three))}  ./dist/${three}`,
    `${sha256(files.get(four)).toUpperCase()}\t${four}`,
    // Other files of the release, and lines that are no checksum at all.
    `${'0'.repeat(64)}  handoff-hub-x86_64-unknown-linux-musl`,
    `${'0'.repeat(64)}  install.sh`,
    '',
    '# a comment',
    // A file named again with the same checksum, with a folder in front as
    // Windows writes one, and a Windows line end.
    `${sha256(files.get(one))}  dist\\${one}\r`,
  ].join('\n');

  const result = await fill('--checksums', sums(text), '--download-base', 'https://downloads.example.test/v0.1.0/');

  assert.equal(result.stderr, '');
  assert.equal(result.status, 0);
  const filled = JSON.parse(written());
  assert.deepEqual(Object.keys(filled.sha256), RELEASE_FILES);
  for (const name of RELEASE_FILES) {
    assert.equal(filled.sha256[name], sha256(files.get(name)));
  }
});

test('a checksum file that lacks a release file fills in nothing', { timeout: PATIENCE }, async (t) => {
  const { fill, written, sums } = unfilled(t);
  const files = standIns();
  files.delete('handoff-x86_64-apple-darwin');
  files.delete('handoff-aarch64-unknown-linux-musl');

  const result = await fill('--download-base', 'https://downloads.example.test', '--checksums', sums(checksumFile(files)));

  assert.equal(result.status, 1);
  assert.equal(
    result.stderr,
    'fill-release: the checksum file holds no checksum for handoff-x86_64-apple-darwin, handoff-aarch64-unknown-linux-musl\n',
  );
  assert.equal(written(), TEMPLATE);
});

// Section 9, Install: no release holds a Windows binary in v1.
test('a line for a Windows binary is passed over: the package holds the four checksums and no other', { timeout: PATIENCE }, async (t) => {
  const { fill, written, sums } = unfilled(t);
  const files = standIns();
  const text = `${checksumFile(files)}${'e'.repeat(64)}  handoff-x86_64-pc-windows-msvc.exe\n`;

  const result = await fill('--download-base', 'https://downloads.example.test/v0.1.0', '--checksums', sums(text));

  assert.equal(result.stderr, '');
  assert.equal(result.status, 0);
  assert.deepEqual(Object.keys(JSON.parse(written()).sha256), [
    'handoff-aarch64-apple-darwin',
    'handoff-x86_64-apple-darwin',
    'handoff-x86_64-unknown-linux-musl',
    'handoff-aarch64-unknown-linux-musl',
  ]);
  assert.doesNotMatch(written(), /windows|msvc|\.exe/i);
});

test('a checksum file that names a file twice with two checksums fills in nothing', { timeout: PATIENCE }, async (t) => {
  const { fill, written, sums } = unfilled(t);
  const text = `${checksumFile(standIns())}${'f'.repeat(64)}  ${HOST.file}\n`;

  const result = await fill('--download-base', 'https://downloads.example.test', '--checksums', sums(text));

  assert.equal(result.status, 1);
  assert.match(result.stderr, new RegExp(`names ${HOST.file} twice, with two checksums`));
  assert.equal(written(), TEMPLATE);
});

test('a download place the wrapper would refuse fills in nothing', { timeout: PATIENCE }, async (t) => {
  const { fill, written, sums } = unfilled(t);
  const file = sums(checksumFile(standIns()));
  for (const base of ['http://downloads.example.test', 'downloads.example.test', '', 'https://downloads.example.test/?a=1']) {
    const result = await fill('--download-base', base, '--checksums', file);
    assert.equal(result.status, 1, base);
    assert.match(result.stderr, /^fill-release: /, base);
    assert.equal(written(), TEMPLATE, base);
  }
});

test('wrong usage is said, and fills in nothing', { timeout: PATIENCE }, async (t) => {
  const { fill, written, sums, folder } = unfilled(t);
  const file = sums(checksumFile(standIns()));
  const wrong = [
    [],
    ['--download-base', 'https://downloads.example.test'],
    ['--checksums', file],
    ['--download-base', 'https://downloads.example.test', '--checksums'],
    ['--download-base', 'https://downloads.example.test', '--checksums', file, 'more'],
    ['--check', '--download-base'],
  ];
  for (const args of wrong) {
    const result = await fill(...args);
    assert.equal(result.status, 1, args.join(' '));
    assert.match(result.stderr, /^fill-release: usage: /, args.join(' '));
    assert.equal(written(), TEMPLATE);
  }
  const missing = await fill('--download-base', 'https://downloads.example.test', '--checksums', path.join(folder, 'no-such-file'));
  assert.equal(missing.status, 1);
  assert.match(missing.stderr, /ENOENT/);
  assert.equal(written(), TEMPLATE);
});

test('the check before publishing refuses a package that is not filled in', { timeout: PATIENCE }, async (t) => {
  const { fill } = unfilled(t);
  const result = await fill('--check');
  assert.equal(result.status, 1);
  assert.match(result.stderr, /^fill-release: .*was not made by a release/);
  assert.equal(result.stdout, '');
});

test('the check before publishing passes a filled package, and only with https and all four checksums', { timeout: PATIENCE }, async (t) => {
  const { copy, fill, sums } = unfilled(t);
  const files = standIns();
  const file = sums(checksumFile(files));
  const release = path.join(copy, 'release.json');

  assert.equal((await fill('--download-base', 'https://downloads.example.test/v0.1.0', '--checksums', file)).status, 0);
  const passed = await fill('--check');
  assert.equal(passed.stderr, '');
  assert.equal(passed.status, 0);
  assert.equal(
    passed.stdout,
    `release.json is filled in for ${VERSION}: https://downloads.example.test/v0.1.0, 4 checksums\n`,
  );
  const good = fs.readFileSync(release, 'utf8');

  // Plain http on this machine is for tests: such a package is not published.
  assert.equal((await fill('--download-base', 'http://127.0.0.1:8080', '--checksums', file)).status, 0);
  const local = await fill('--check');
  assert.equal(local.status, 1);
  assert.match(local.stderr, /A published package downloads over https/);

  // A checksum taken out by hand.
  const lacking = JSON.parse(good);
  delete lacking.sha256['handoff-x86_64-apple-darwin'];
  fs.writeFileSync(release, JSON.stringify(lacking));
  const short = await fill('--check');
  assert.equal(short.status, 1);
  assert.match(short.stderr, /holds no checksum for handoff-x86_64-apple-darwin/);

  // Filled in for one version, and the version changed afterwards.
  const stale = JSON.parse(good);
  stale.version = '0.0.9';
  fs.writeFileSync(release, JSON.stringify(stale));
  const old = await fill('--check');
  assert.equal(old.status, 1);
  assert.match(old.stderr, /filled in for version 0\.0\.9, but this is version/);
});

test('npm runs the check before it publishes', () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(PACKAGE, 'package.json'), 'utf8'));
  assert.equal(manifest.scripts.prepublishOnly, 'node scripts/fill-release.js --check');
});

test('a package filled in by the release step downloads, verifies and runs', { skip: !RUNS_SCRIPTS && 'the stand-in binaries are shell scripts', timeout: PATIENCE }, async (t) => {
  const { folder, copy, fill, sums } = unfilled(t);
  const files = standIns();
  const server = await serve(t, files);
  const home = path.join(folder, 'home');
  fs.mkdirSync(home);

  assert.equal((await fill('--download-base', `${server.base}/`, '--checksums', sums(checksumFile(files)))).status, 0);
  const result = await wrapper(copy, ['args', 'init'], { home });

  assert.equal(result.stderr, '');
  assert.equal(result.stdout, `stand-in ${HOST.file}\n[init]\n`);
  assert.deepEqual(server.requests, [`/${HOST.file}`]);
});
