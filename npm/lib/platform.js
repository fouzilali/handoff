'use strict';

// Section 9, Install: release builds cover macOS on Apple silicon and Intel,
// and Linux on x86-64 and ARM64 as static musl binaries. Windows is not
// supported in v1: no release holds a Windows binary, and the npm wrapper
// says so on Windows and installs nothing.

const { Failure } = require('./failure.js');

/**
 * The four release builds, by the names Node gives the platform and the
 * architecture. Each value is the Rust target triple of the build.
 */
const TARGETS = new Map([
  ['darwin arm64', 'aarch64-apple-darwin'],
  ['darwin x64', 'x86_64-apple-darwin'],
  ['linux x64', 'x86_64-unknown-linux-musl'],
  ['linux arm64', 'aarch64-unknown-linux-musl'],
]);

/** The name of the release file of a target triple: `handoff-<triple>`. */
function fileOf(triple) {
  return `handoff-${triple}`;
}

/** The names of the four files every release holds. */
const RELEASE_FILES = Object.freeze([...TARGETS.values()].map(fileOf));

/**
 * What the wrapper says on Windows, in one line. It is said before anything
 * is read or downloaded (sections 9 and 13).
 */
const NO_WINDOWS =
  'Windows is not supported in v1 of handoff. No release holds a Windows binary, ' +
  'so nothing was downloaded or installed.';

/**
 * The build for a platform and an architecture, as `process.platform` and
 * `process.arch` name them:
 *
 * - `triple`: the Rust target triple
 * - `file`: the name of the release file to download
 * - `binary`: the name the binary is kept under, `handoff`
 *
 * Throws a `Failure` on Windows, whatever the architecture, and a `Failure`
 * that names the platform when there is no build for it.
 */
function targetFor(platform, arch) {
  if (platform === 'win32') {
    throw new Failure(NO_WINDOWS);
  }
  const triple = TARGETS.get(`${platform} ${arch}`);
  if (triple === undefined) {
    throw new Failure(
      `there is no release build for ${platform} on ${arch}. ` +
        'Builds exist for macOS (arm64 and x64) and Linux (x64 and arm64). ' +
        'On this machine, build handoff from source with `cargo install` from the repository.',
    );
  }
  return {
    triple,
    file: fileOf(triple),
    binary: 'handoff',
  };
}

module.exports = { NO_WINDOWS, RELEASE_FILES, targetFor };
