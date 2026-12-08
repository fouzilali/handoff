'use strict';

// Section 9, Install: the wrapper downloads the binary for the platform.
// These tests are about the download alone: what it follows, what it
// refuses, and that a file cut short is never taken for a whole one.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const { IDLE_MS, MAX_REDIRECTS, download } = require('../lib/download.js');
const { Failure } = require('../lib/failure.js');
const { PATIENCE, serve, sha256, temporaryFolder } = require('./support/kit.js');

const BODY = Buffer.from('#!/bin/sh\nprintf "a stand-in binary\\n"\n'.repeat(4000));
const FILES = new Map([['handoff-test', BODY]]);

/** Downloads `url` into a new file in a temporary folder, and gives the file's path too. */
async function fetch(t, url, limits = {}) {
  const file = path.join(temporaryFolder(t), 'download');
  const fd = fs.openSync(file, 'wx', 0o600);
  try {
    const result = await download({ url, fd, ...limits });
    return { ...result, file };
  } finally {
    fs.closeSync(fd);
  }
}

/** Asserts that the download of `url` fails with a `Failure` that matches `pattern`. */
async function fails(t, url, pattern, limits) {
  await assert.rejects(fetch(t, url, limits), (error) => {
    assert.ok(error instanceof Failure, `not a Failure: ${error && error.stack}`);
    assert.match(error.message, pattern);
    return true;
  });
}

test('a download writes the file and gives its SHA-256 and size', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES);
  const { digest, bytes, file } = await fetch(t, `${server.base}/handoff-test`);
  assert.equal(digest.toString('hex'), sha256(BODY));
  assert.equal(bytes, BODY.length);
  assert.deepEqual(fs.readFileSync(file), BODY);
  assert.deepEqual(server.requests, ['/handoff-test']);
});

test('the file is asked for as it is, not compressed', { timeout: PATIENCE }, async (t) => {
  // The checksum in the package is of the file itself.
  const asked = [];
  const server = await serve(t, FILES, (request) => {
    asked.push(request.headers);
    return false;
  });
  await fetch(t, `${server.base}/handoff-test`);
  assert.equal(asked.length, 1);
  assert.equal(asked[0]['accept-encoding'], 'identity');
});

test('a body sent in pieces without a length is downloaded whole', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(200);
    response.write(BODY.subarray(0, 1000));
    setImmediate(() => response.end(BODY.subarray(1000)));
    return true;
  });
  const { digest, file } = await fetch(t, `${server.base}/handoff-test`);
  assert.equal(digest.toString('hex'), sha256(BODY));
  assert.deepEqual(fs.readFileSync(file), BODY);
});

test('redirects are followed, each kind, absolute and relative', { timeout: PATIENCE }, async (t) => {
  const other = await serve(t, FILES);
  const statuses = [301, 302, 303, 307, 308];
  const server = await serve(t, FILES, (request, response) => {
    const match = /^\/hop\/(\d)$/.exec(request.url);
    if (match === null) {
      return false;
    }
    const hop = Number(match[1]);
    const location =
      hop === statuses.length - 1 ? `${other.base}/handoff-test?signature=1` : `/hop/${hop + 1}`;
    response.writeHead(statuses[hop], { location }).end();
    return true;
  });
  const { digest } = await fetch(t, `${server.base}/hop/0`);
  assert.equal(digest.toString('hex'), sha256(BODY));
  assert.deepEqual(server.requests, ['/hop/0', '/hop/1', '/hop/2', '/hop/3', '/hop/4']);
  assert.deepEqual(other.requests, ['/handoff-test?signature=1']);
  assert.equal(statuses.length, MAX_REDIRECTS);
});

test('a redirect to plain http is refused, and the place is not asked', { timeout: PATIENCE }, async (t) => {
  // The name cannot be looked up, and it never is: the URL is refused first.
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(302, { location: 'http://downloads.example.test/handoff-test?token=secret' }).end();
    return true;
  });
  await fails(
    t,
    `${server.base}/handoff-test`,
    /^refused the redirect from http:\/\/127\.0\.0\.1:\d+\/handoff-test to http:\/\/downloads\.example\.test\/handoff-test: only https is accepted$/,
  );
  assert.deepEqual(server.requests, ['/handoff-test']);
});

test('a redirect to another scheme, or to nowhere, is refused', { timeout: PATIENCE }, async (t) => {
  let location;
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(302, location === undefined ? {} : { location }).end();
    return true;
  });
  location = 'file:///bin/sh';
  await fails(t, `${server.base}/handoff-test`, /refused the redirect .* only https is accepted/);
  location = 'ftp://127.0.0.1/handoff-test';
  await fails(t, `${server.base}/handoff-test`, /refused the redirect .* only https is accepted/);
  location = undefined;
  await fails(t, `${server.base}/handoff-test`, /answered 302 without saying where to go/);
});

test('a download that starts on plain http elsewhere is refused before any request', async (t) => {
  await fails(t, 'http://downloads.example.test/handoff-test', /^refused to download from http:\/\/downloads\.example\.test\/handoff-test: only https is accepted$/);
  await fails(t, 'ftp://127.0.0.1/handoff-test', /only https is accepted/);
  await fails(t, 'no url at all', /is not a URL/);
});

test('redirects without end are given up', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(302, { location: `/again/${server.requests.length}` }).end();
    return true;
  });
  await fails(t, `${server.base}/again/0`, /gave up after 5 redirects/);
  assert.equal(server.requests.length, MAX_REDIRECTS + 1);
});

test('an answer that is not 200 is no download', { timeout: PATIENCE }, async (t) => {
  let status;
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(status).end(status === 204 || status === 304 ? undefined : 'an error page, not a binary\n');
    return true;
  });
  for (status of [404, 403, 500, 503, 204, 206, 304]) {
    await fails(t, `${server.base}/handoff-test`, new RegExp(`/handoff-test answered ${status}$`));
  }
});

test('a body cut short of its declared length is refused', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(200, { 'content-length': BODY.length });
    response.write(BODY.subarray(0, BODY.length / 2), () => response.destroy());
    return true;
  });
  await fails(t, `${server.base}/handoff-test`, /the download from http:\/\/127\.0\.0\.1:\d+\/handoff-test was cut short/);
});

test('a body in pieces whose connection closes before the last piece is refused', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(200);
    response.write(BODY.subarray(0, BODY.length / 2), () => response.destroy());
    return true;
  });
  await fails(t, `${server.base}/handoff-test`, /was cut short/);
});

test('a connection closed before any answer is said to be unreachable', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES, (request) => {
    request.socket.destroy();
    return true;
  });
  await fails(t, `${server.base}/handoff-test`, /^could not reach http:\/\/127\.0\.0\.1:\d+\/handoff-test: /);
});

test('a server that is down is said to be unreachable', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES);
  await server.close();
  await fails(t, `${server.base}/handoff-test`, /^could not reach http:\/\/127\.0\.0\.1:\d+\/handoff-test: .*ECONNREFUSED/);
});

test('a name with several addresses, none of them reached, is reported with the reason', { timeout: PATIENCE }, async (t) => {
  // Where `localhost` is both 127.0.0.1 and ::1, Node tries each address
  // and its error has no message of its own, only one error for each.
  const server = await serve(t, FILES);
  await server.close();
  await fails(
    t,
    `http://localhost:${server.port}/handoff-test`,
    new RegExp(`^could not reach http://localhost:${server.port}/handoff-test: connect ECONNREFUSED \\S+:${server.port}`),
  );
});

test('a server that never answers is given up', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES, () => true);
  await fails(t, `${server.base}/handoff-test`, /sent nothing for 0\.3 seconds/, { idleMs: 300 });
});

test('a server that is slow to answer is waited for, up to the limit', { timeout: PATIENCE }, async (t) => {
  // Node gives up on a silent connection of its own accord after 5 seconds.
  // The limit that counts is the download's own, which is longer.
  const server = await serve(t, FILES, (request, response) => {
    setTimeout(() => response.writeHead(200, { 'content-length': BODY.length }).end(BODY), 6000);
    return true;
  });
  const { digest } = await fetch(t, `${server.base}/handoff-test`);
  assert.equal(digest.toString('hex'), sha256(BODY));
  assert.ok(IDLE_MS > 6000);
});

test('a server that stops in the middle of the body is given up', { timeout: PATIENCE }, async (t) => {
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(200, { 'content-length': BODY.length });
    response.write(BODY.subarray(0, 100));
    return true;
  });
  await fails(t, `${server.base}/handoff-test`, /sent nothing for 0\.3 seconds/, { idleMs: 300 });
});

/**
 * What the report of a place that did not answer ends with, as the source
 * of a pattern. `variable` is the one Node reads for the URL's scheme.
 */
function proxyAdvice(variable) {
  return (
    `\\. If this network needs a proxy: Node uses ${variable} only when ` +
    'NODE_USE_ENV_PROXY=1 is set as well \\(Node 22\\.21, 24\\.5 or later\\)\\.$'
  );
}

test('a place that did not answer at all is reported with what to do behind a proxy', { timeout: PATIENCE }, async (t) => {
  // Node's client does not use the proxy the environment names unless Node
  // was started with NODE_USE_ENV_PROXY=1. Behind a proxy a download then
  // fails like any place that cannot be reached, and the report says so.
  const down = await serve(t, FILES);
  await down.close();
  const refusedBy = `connect ECONNREFUSED 127\\.0\\.0\\.1:${down.port}`;
  await fails(
    t,
    `${down.base}/handoff-test`,
    new RegExp(`^could not reach http://127\\.0\\.0\\.1:${down.port}/handoff-test: ${refusedBy}${proxyAdvice('HTTP_PROXY')}`),
  );
  // Over https the variable is another one. Nothing listens on the port, so
  // the connection is refused before anything is said.
  await fails(
    t,
    `https://127.0.0.1:${down.port}/handoff-test`,
    new RegExp(`^could not reach https://127\\.0\\.0\\.1:${down.port}/handoff-test: ${refusedBy}${proxyAdvice('HTTPS_PROXY')}`),
  );

  // A place that takes the connection and then says nothing, as one behind
  // a firewall may.
  const silent = await serve(t, FILES, () => true);
  await fails(
    t,
    `${silent.base}/handoff-test`,
    new RegExp(`^http://127\\.0\\.0\\.1:${silent.port}/handoff-test sent nothing for 0\\.3 seconds${proxyAdvice('HTTP_PROXY')}`),
    { idleMs: 300 },
  );
});

test('a place that answered is not reported as a matter of proxies', { timeout: PATIENCE }, async (t) => {
  // Whatever went wrong then, the place was reached.
  const half = (response, then) => {
    response.writeHead(200, { 'content-length': BODY.length });
    response.write(BODY.subarray(0, BODY.length / 2), then);
  };
  const cases = [
    [(response) => response.writeHead(404).end('no such file\n'), {}, /answered 404$/],
    [(response) => response.writeHead(302, { location: 'http://downloads.example.test/' }).end(), {}, /^refused the redirect .* only https is accepted$/],
    [(response) => half(response), { idleMs: 300 }, /sent nothing for 0\.3 seconds$/],
    [(response) => half(response, () => response.destroy()), {}, /was cut short$/],
    [(response) => response.writeHead(200).end(BODY), { maxBytes: BODY.length - 1 }, /which is no handoff binary$/],
  ];
  let answer;
  const server = await serve(t, FILES, (request, response) => {
    answer(response);
    return true;
  });
  for (const [how, limits, pattern] of cases) {
    answer = how;
    await assert.rejects(fetch(t, `${server.base}/handoff-test`, limits), (error) => {
      assert.ok(error instanceof Failure, `not a Failure: ${error && error.stack}`);
      assert.match(error.message, pattern);
      assert.doesNotMatch(error.message, /proxy/i);
      return true;
    });
  }
});

test('a body larger than any binary is refused, declared or not', { timeout: PATIENCE }, async (t) => {
  let declare;
  const server = await serve(t, FILES, (request, response) => {
    response.writeHead(200, declare ? { 'content-length': BODY.length } : {});
    response.end(BODY);
    return true;
  });
  const limits = { maxBytes: BODY.length - 1 };
  const pattern = new RegExp(`sends more than ${BODY.length - 1} bytes, which is no handoff binary`);
  declare = true;
  await fails(t, `${server.base}/handoff-test`, pattern, limits);
  declare = false;
  await fails(t, `${server.base}/handoff-test`, pattern, limits);
  // A body of exactly the limit is taken.
  const { bytes } = await fetch(t, `${server.base}/handoff-test`, { maxBytes: BODY.length });
  assert.equal(bytes, BODY.length);
});
