'use strict';

// Section 9, Install: each release publishes checksums. The wrapper carries
// them in `release.json`, with the one place its files are downloaded from.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const { Failure } = require('../lib/failure.js');
const { checkedUrl, parseRelease, readRelease } = require('../lib/release.js');
const { temporaryFolder } = require('./support/kit.js');

const A = 'a'.repeat(64);
const B = 'b'.repeat(64);

/** The text of a `release.json` with these members. */
function filled(members = {}) {
  return JSON.stringify({
    version: '0.1.0',
    download_base: 'https://downloads.example.test/v0.1.0',
    sha256: { 'handoff-aarch64-apple-darwin': A, 'handoff-x86_64-unknown-linux-musl': B },
    ...members,
  });
}

/** Asserts that reading `text` fails with a message that matches `pattern`. */
function refused(text, pattern, version = '0.1.0') {
  assert.throws(
    () => parseRelease(text, version),
    (error) => {
      assert.ok(error instanceof Failure, `not a Failure: ${error}`);
      assert.match(error.message, pattern);
      return true;
    },
  );
}

test('a filled release gives the version, each checksum and each URL', () => {
  const release = parseRelease(filled(), '0.1.0');
  assert.equal(release.version, '0.1.0');
  assert.equal(release.checksumOf('handoff-aarch64-apple-darwin'), A);
  assert.equal(release.checksumOf('handoff-x86_64-unknown-linux-musl'), B);
  assert.equal(
    release.urlOf('handoff-aarch64-apple-darwin'),
    'https://downloads.example.test/v0.1.0/handoff-aarch64-apple-darwin',
  );
});

test('a download place written with a slash at its end gives the same URL', () => {
  const release = parseRelease(filled({ download_base: 'https://downloads.example.test/v0.1.0//' }), '0.1.0');
  assert.equal(
    release.urlOf('handoff-aarch64-apple-darwin'),
    'https://downloads.example.test/v0.1.0/handoff-aarch64-apple-darwin',
  );
});

test('the release.json in the repository is not filled in, and is refused as such', () => {
  const template = '{\n  "version": "",\n  "download_base": "",\n  "sha256": {}\n}\n';
  refused(template, /was not made by a release/);
  refused('{}', /was not made by a release/);
  refused(filled({ download_base: '' }), /was not made by a release/);
  refused(filled({ version: '' }), /was not made by a release/);
});

test('a package folder without a release.json is refused the same way', (t) => {
  const folder = temporaryFolder(t);
  fs.writeFileSync(path.join(folder, 'package.json'), '{"version":"0.1.0"}');
  assert.throws(() => readRelease(folder), /was not made by a release/);
  fs.writeFileSync(path.join(folder, 'release.json'), filled());
  assert.equal(readRelease(folder).version, '0.1.0');
});

test('a file with no checksum in the package is not downloaded', () => {
  const release = parseRelease(filled(), '0.1.0');
  assert.throws(
    () => release.checksumOf('handoff-x86_64-apple-darwin'),
    (error) => error instanceof Failure && /holds no checksum for handoff-x86_64-apple-darwin/.test(error.message),
  );
  // A name that every object has is no checksum either.
  assert.throws(() => release.checksumOf('constructor'), Failure);
  assert.throws(() => release.checksumOf('__proto__'), Failure);
});

test('a checksum that is not 64 lower-case hex characters is refused', () => {
  const name = 'handoff-aarch64-apple-darwin';
  for (const bad of ['', 'abc', 'A'.repeat(64), 'g'.repeat(64), 'a'.repeat(63), 'a'.repeat(65), 7, null]) {
    refused(filled({ sha256: { [name]: bad } }), /is not 64 hex characters/);
  }
});

test('checksums filled in for another version are refused', () => {
  refused(filled(), /filled in for version 0\.1\.0, but this is version 0\.2\.0/, '0.2.0');
  refused(filled({ version: 1 }), /filled in for version 1/);
});

test('a version that could not name a folder is refused', () => {
  for (const bad of ['../0.1.0', '0.1', 'v0.1.0', '0.1.0/x', '', '0.1.0\\x', '..', undefined, 1]) {
    assert.throws(
      () => parseRelease(filled({ version: bad }), bad),
      (error) => error instanceof Failure && /is not a version/.test(error.message),
      `version ${bad}`,
    );
  }
  for (const good of ['0.1.0', '12.0.3', '0.1.0-rc.1', '1.0.0+build.5']) {
    assert.equal(parseRelease(filled({ version: good }), good).version, good);
  }
});

test('text that is not a JSON object is refused', () => {
  refused('', /is not JSON/);
  refused('{', /is not JSON/);
  refused('null', /is not a JSON object/);
  refused('[]', /is not a JSON object/);
  refused('"text"', /is not a JSON object/);
  refused(filled({ sha256: [] }), /sha256 .* is not a JSON object/);
  refused(filled({ sha256: null }), /sha256 .* is not a JSON object/);
  refused(filled({ download_base: 5 }), /download_base .* is not text/);
});

test('the download place is https, or plain http on this machine only', () => {
  for (const good of [
    'https://downloads.example.test/v0.1.0',
    'https://github.com/owner/repository/releases/download/v0.1.0',
    'http://127.0.0.1:8080',
    'http://localhost:8080/files',
    'http://[::1]:8080',
  ]) {
    assert.equal(parseRelease(filled({ download_base: good }), '0.1.0').urlOf('x'), `${good}/x`);
  }
  for (const bad of [
    'http://downloads.example.test/v0.1.0',
    'http://127.0.0.1.example.test/',
    'http://localhost.example.test/',
    'ftp://downloads.example.test/',
    'file:///tmp/files',
    '//downloads.example.test/',
  ]) {
    refused(filled({ download_base: bad }), /only https is accepted|is not a URL/);
  }
  refused(filled({ download_base: 'not a url' }), /is not a URL/);
  refused(filled({ download_base: 'https://user:secret@downloads.example.test/' }), /holds user info/);
  refused(filled({ download_base: 'https://downloads.example.test/?token=1' }), /holds a query or a fragment/);
  refused(filled({ download_base: 'https://downloads.example.test/#part' }), /holds a query or a fragment/);
});

test('a redirect never leads to plain http, except from this machine to this machine', () => {
  const https = new URL('https://downloads.example.test/v0.1.0/handoff');
  const local = new URL('http://127.0.0.1:8080/handoff');

  assert.equal(checkedUrl('https://objects.example.test/a?sig=1', https).href, 'https://objects.example.test/a?sig=1');
  assert.equal(checkedUrl('/other', https).href, 'https://downloads.example.test/other');
  assert.equal(checkedUrl('https://objects.example.test/a', local).href, 'https://objects.example.test/a');
  assert.equal(checkedUrl('/other', local).href, 'http://127.0.0.1:8080/other');
  assert.equal(checkedUrl('http://localhost:9090/a', local).href, 'http://localhost:9090/a');

  const downgrades = [
    ['http://downloads.example.test/v0.1.0/handoff', https],
    ['http://127.0.0.1:8080/handoff', https],
    ['http://localhost/handoff', https],
    ['http://objects.example.test/a', local],
    ['ftp://127.0.0.1/handoff', local],
    ['file:///bin/sh', local],
    ['data:text/plain,hello', https],
  ];
  for (const [to, from] of downgrades) {
    assert.throws(
      () => checkedUrl(to, from),
      (error) => error instanceof Failure && /refused the redirect from .* only https is accepted/.test(error.message),
      `${from.href} to ${to}`,
    );
  }
  assert.throws(() => checkedUrl('http://[', https), /redirected to something that is not a URL/);
});

test('a refusal does not repeat the query of a URL, which may hold a token', () => {
  const from = new URL('https://downloads.example.test/handoff?token=secret-one');
  assert.throws(
    () => checkedUrl('http://objects.example.test/a?signature=secret-two#secret-three', from),
    (error) => {
      assert.doesNotMatch(error.message, /secret/);
      assert.match(error.message, /https:\/\/downloads\.example\.test\/handoff to http:\/\/objects\.example\.test\/a:/);
      return true;
    },
  );
});
