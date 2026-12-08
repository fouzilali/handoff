'use strict';

// Section 9, Install: each release publishes checksums, and both installers
// refuse a binary that does not match.
//
// The checksums of a release are inside the package it publishes, in
// `release.json`, which the release fills in:
//
//   {
//     "version": "0.1.0",
//     "download_base": "https://<where the release files are served>",
//     "sha256": { "handoff-aarch64-apple-darwin": "<64 hex characters>", ... }
//   }
//
// So a binary is checked against what npm delivered, and not against
// anything the place it is downloaded from says about itself.

const fs = require('node:fs');
const path = require('node:path');

const { Failure } = require('./failure.js');

/** The hosts that may be reached over plain http: this machine, for tests. */
const LOOPBACK = new Set(['localhost', '127.0.0.1', '[::1]']);

/** What a version may look like. It names a folder, so it holds no separator. */
const VERSION = /^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?$/;

/** A SHA-256 as this package holds it: 64 hex characters in lower case. */
const SHA256 = /^[0-9a-f]{64}$/;

/** What is said when the package holds nothing to verify a binary against. */
const NOT_A_RELEASE =
  'this copy of @handoffmd/cli was not made by a release: it does not say where ' +
  'the handoff binary is downloaded from or what its checksum is, so it cannot ' +
  'verify a binary and runs none. Use a published version of the package, or ' +
  'build handoff from source with `cargo install` from the repository.';

/** A URL as it is shown to a person: without user info, query or fragment. */
function shown(url) {
  return `${url.protocol}//${url.host}${url.pathname}`;
}

/**
 * Checks a URL the wrapper is about to download from, and gives it parsed.
 *
 * `from` is the URL whose answer redirected here, or `null` for the first
 * one. A relative redirect is resolved against it.
 *
 * Accepted: `https`. Plain `http` is accepted only to this machine
 * (`localhost`, `127.0.0.1`, `[::1]`), which is how the tests serve files,
 * and only when the download did not start on `https`. So a redirect never
 * leads from `https` to `http`, and never from this machine to plain `http`
 * elsewhere. Every other scheme is refused, and so is user info in the URL.
 */
function checkedUrl(text, from) {
  let url;
  try {
    url = from === null ? new URL(text) : new URL(text, from);
  } catch {
    throw new Failure(
      from === null
        ? 'the place to download from is not a URL'
        : `${shown(from)} redirected to something that is not a URL`,
    );
  }
  const secure = url.protocol === 'https:';
  const local =
    url.protocol === 'http:' &&
    LOOPBACK.has(url.hostname) &&
    (from === null || from.protocol === 'http:');
  if (!secure && !local) {
    throw new Failure(
      from === null
        ? `refused to download from ${shown(url)}: only https is accepted`
        : `refused the redirect from ${shown(from)} to ${shown(url)}: only https is accepted`,
    );
  }
  if (url.username !== '' || url.password !== '') {
    throw new Failure(`refused to download from ${shown(url)}: the URL holds user info`);
  }
  return url;
}

/**
 * What a release wrote into the package.
 *
 * - `version`: the version of the package and of the binaries
 * - `checksumOf(file)`: the SHA-256 of a release file, in hex
 * - `urlOf(file)`: where a release file is downloaded from
 */
class Release {
  constructor(version, base, checksums) {
    this.version = version;
    this.base = base;
    this.checksums = checksums;
  }

  /** The SHA-256 this package holds for `file`. Throws when it holds none. */
  checksumOf(file) {
    const checksum = this.checksums.get(file);
    if (checksum === undefined) {
      throw new Failure(
        `this copy of @handoffmd/cli holds no checksum for ${file}, so it cannot ` +
          'verify that file and does not download it.',
      );
    }
    return checksum;
  }

  /** The URL of `file`: the download place, a slash, and the file's name. */
  urlOf(file) {
    return `${this.base}/${file}`;
  }
}

/**
 * Reads the text of `release.json` for a package of version `packageVersion`.
 *
 * Throws a `Failure` when the file was not filled in by a release, when it
 * was filled in for another version, when the download place is not one
 * `checkedUrl` accepts, or when a checksum is not 64 hex characters.
 */
function parseRelease(text, packageVersion) {
  if (typeof packageVersion !== 'string' || !VERSION.test(packageVersion)) {
    throw new Failure('the version in package.json of @handoffmd/cli is not a version');
  }
  let json;
  try {
    json = JSON.parse(text);
  } catch {
    throw new Failure('release.json of @handoffmd/cli is not JSON');
  }
  if (json === null || typeof json !== 'object' || Array.isArray(json)) {
    throw new Failure('release.json of @handoffmd/cli is not a JSON object');
  }
  const { version, download_base: base, sha256 } = json;
  if (version === '' || base === '' || version === undefined || base === undefined) {
    throw new Failure(NOT_A_RELEASE);
  }
  if (version !== packageVersion) {
    throw new Failure(
      `release.json of @handoffmd/cli was filled in for version ${String(version)}, ` +
        `but this is version ${packageVersion}. Its checksums are not this version's.`,
    );
  }
  if (typeof base !== 'string') {
    throw new Failure('download_base in release.json of @handoffmd/cli is not text');
  }
  const url = checkedUrl(base, null);
  if (url.search !== '' || url.hash !== '') {
    throw new Failure('download_base in release.json of @handoffmd/cli holds a query or a fragment');
  }
  if (sha256 === null || typeof sha256 !== 'object' || Array.isArray(sha256)) {
    throw new Failure('sha256 in release.json of @handoffmd/cli is not a JSON object');
  }
  const checksums = new Map();
  for (const [file, checksum] of Object.entries(sha256)) {
    if (typeof checksum !== 'string' || !SHA256.test(checksum)) {
      throw new Failure(
        `the checksum of ${file} in release.json of @handoffmd/cli is not 64 hex characters`,
      );
    }
    checksums.set(file, checksum);
  }
  return new Release(version, base.replace(/\/+$/, ''), checksums);
}

/** The version in the `package.json` of the package in the folder `root`. */
function packageVersion(root) {
  return JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8')).version;
}

/** Reads what the release wrote into the package in the folder `root`. */
function readRelease(root) {
  let text;
  try {
    text = fs.readFileSync(path.join(root, 'release.json'), 'utf8');
  } catch (error) {
    if (error.code === 'ENOENT') {
      throw new Failure(NOT_A_RELEASE);
    }
    throw error;
  }
  return parseRelease(text, packageVersion(root));
}

module.exports = { checkedUrl, packageVersion, parseRelease, readRelease, shown };
