'use strict';

// Section 9, Install: the wrapper downloads the binary for the platform, and
// release builds cover four platforms: macOS on Apple silicon and Intel, and
// Linux on x86-64 and ARM64. Windows is not supported in v1: no release
// holds a Windows binary, and the wrapper says so there and installs nothing.

const assert = require('node:assert/strict');
const { test } = require('node:test');

const { Failure } = require('../lib/failure.js');
const { NO_WINDOWS, RELEASE_FILES, targetFor } = require('../lib/platform.js');

test('each of the four platforms of section 9 has its release file', () => {
  const builds = [
    ['darwin', 'arm64', 'aarch64-apple-darwin', 'handoff-aarch64-apple-darwin', 'handoff'],
    ['darwin', 'x64', 'x86_64-apple-darwin', 'handoff-x86_64-apple-darwin', 'handoff'],
    ['linux', 'x64', 'x86_64-unknown-linux-musl', 'handoff-x86_64-unknown-linux-musl', 'handoff'],
    ['linux', 'arm64', 'aarch64-unknown-linux-musl', 'handoff-aarch64-unknown-linux-musl', 'handoff'],
  ];
  for (const [platform, arch, triple, file, binary] of builds) {
    assert.deepEqual(targetFor(platform, arch), { triple, file, binary });
  }
});

test('the release files are the four of section 9 and no other', () => {
  assert.deepEqual(RELEASE_FILES, [
    'handoff-aarch64-apple-darwin',
    'handoff-x86_64-apple-darwin',
    'handoff-x86_64-unknown-linux-musl',
    'handoff-aarch64-unknown-linux-musl',
  ]);
});

test('no release file is a Windows binary', () => {
  for (const name of RELEASE_FILES) {
    assert.doesNotMatch(name, /windows|msvc|\.exe$/i, name);
  }
});

test('on Windows there is no build, whatever the processor: one line says so', () => {
  for (const arch of ['x64', 'arm64', 'ia32', '']) {
    assert.throws(
      () => targetFor('win32', arch),
      (error) => {
        assert.ok(error instanceof Failure);
        assert.equal(error.message, NO_WINDOWS);
        return true;
      },
      arch,
    );
  }
  assert.match(NO_WINDOWS, /^Windows is not supported in v1 of handoff\./);
  assert.match(NO_WINDOWS, /nothing was downloaded or installed\.$/);
  assert.doesNotMatch(NO_WINDOWS, /\n/);
});

test('a platform without a release build is named, with what to do', () => {
  const others = [
    ['linux', 'arm'],
    ['linux', 'riscv64'],
    ['freebsd', 'x64'],
    ['android', 'arm64'],
    ['darwin', 'ppc64'],
  ];
  for (const [platform, arch] of others) {
    assert.throws(
      () => targetFor(platform, arch),
      (error) => {
        assert.ok(error instanceof Failure);
        assert.match(error.message, new RegExp(`no release build for ${platform} on ${arch}`));
        assert.match(error.message, /macOS \(arm64 and x64\) and Linux \(x64 and arm64\)\./);
        assert.doesNotMatch(error.message, /Windows/);
        assert.match(error.message, /cargo install/);
        return true;
      },
    );
  }
});

test('a name that is not a platform at all is refused like any other', () => {
  for (const [platform, arch] of [['__proto__', 'x64'], ['darwin', 'constructor'], ['', '']]) {
    assert.throws(() => targetFor(platform, arch), Failure);
  }
});
