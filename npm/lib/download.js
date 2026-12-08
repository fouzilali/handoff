'use strict';

// Section 9, Install: the wrapper downloads the binary for the platform.
//
// A download goes into a file the caller opened. Nothing here decides
// whether the bytes are the right ones: the caller compares the SHA-256
// given back with the one the package holds.

const crypto = require('node:crypto');
const fs = require('node:fs');

const { Failure } = require('./failure.js');
const { checkedUrl, shown } = require('./release.js');

/** How many redirects are followed before the download is given up. */
const MAX_REDIRECTS = 5;

/**
 * The most bytes a download may hold. A release binary is far smaller, so
 * a place that sends more is not sending one, and the drive is not filled.
 */
const MAX_BYTES = 256 * 1024 * 1024;

/** How long the other side may send nothing before the download is given up. */
const IDLE_MS = 30000;

/** The answers that send the download somewhere else. */
const REDIRECTS = new Set([301, 302, 303, 307, 308]);

/**
 * Why a request failed, in Node's words. When a name has several addresses
 * and none of them was reached, Node's error has no message of its own: it
 * holds one error for each address, and their messages are given instead.
 */
function reason(error) {
  if (error.message) {
    return error.message;
  }
  const each = Array.isArray(error.errors) ? error.errors.map((one) => one.message) : [];
  return each.length > 0 ? each.join(', ') : error.code || 'no reason was given';
}

/**
 * What the report of a place that did not answer at all ends with: that a
 * proxy may be why, and how Node is told to use one.
 *
 * Node's client does not use the proxy the environment names unless Node
 * was started with `NODE_USE_ENV_PROXY=1`, which Node knows from 22.21 and
 * from 24.5 ("Built-in Proxy Support" in Node's documentation of `http`).
 * `curl` uses that proxy unasked, so behind one `install.sh` works where
 * this download does not, and the bare report would not say why.
 *
 * The variable named is the one Node reads for the scheme of `url`.
 */
function proxyAdvice(url) {
  const variable = url.protocol === 'https:' ? 'HTTPS_PROXY' : 'HTTP_PROXY';
  return (
    `. If this network needs a proxy: Node uses ${variable} only when ` +
    'NODE_USE_ENV_PROXY=1 is set as well (Node 22.21, 24.5 or later).'
  );
}

/** Writes all of `chunk` to the open file `fd`. */
function writeAll(fd, chunk) {
  let done = 0;
  while (done < chunk.length) {
    done += fs.writeSync(fd, chunk, done, chunk.length - done);
  }
}

/**
 * Makes one request. Resolves with `{ location }` when the answer is a
 * redirect, and otherwise with `{ digest, bytes }` once the whole body is
 * in the file.
 */
function get(url, fd, { maxBytes, idleMs }) {
  // Loaded here, so that a run that finds its binary in the cache never
  // loads the network code.
  const client = url.protocol === 'https:' ? require('node:https') : require('node:http');
  const place = shown(url);
  return new Promise((settle, refuse) => {
    let response = null;
    // Once the outcome is known, nothing more is written to the file: the
    // caller may have closed it.
    let settled = false;
    const resolve = (value) => {
      settled = true;
      settle(value);
    };
    const reject = (failure) => {
      settled = true;
      refuse(failure);
    };
    const tooLarge = () =>
      new Failure(`${place} sends more than ${maxBytes} bytes, which is no handoff binary`);

    const request = client.get(url, {
      timeout: idleMs,
      headers: {
        accept: 'application/octet-stream',
        // The checksum is of the file itself, not of a compressed form of it.
        'accept-encoding': 'identity',
        connection: 'close',
        'user-agent': '@handoffmd/cli',
      },
    });
    // As long as the place has not answered, a proxy may be what is missing.
    request.on('timeout', () => {
      const silent = `${place} sent nothing for ${idleMs / 1000} seconds`;
      reject(new Failure(response === null ? silent + proxyAdvice(url) : silent));
      (response === null ? request : response).destroy();
    });
    request.on('error', (error) => {
      reject(
        new Failure(
          response === null
            ? `could not reach ${place}: ${reason(error)}${proxyAdvice(url)}`
            : `the download from ${place} was cut short`,
        ),
      );
    });
    request.on('response', (answer) => {
      response = answer;
      // A connection that closes before the body is complete ends here.
      answer.on('error', () => reject(new Failure(`the download from ${place} was cut short`)));

      const status = answer.statusCode;
      if (REDIRECTS.has(status)) {
        const location = answer.headers.location;
        if (location === undefined || location === '') {
          reject(new Failure(`${place} answered ${status} without saying where to go`));
        } else {
          resolve({ location });
        }
        answer.destroy();
        return;
      }
      if (status !== 200) {
        reject(new Failure(`${place} answered ${status}`));
        answer.destroy();
        return;
      }
      if (Number(answer.headers['content-length']) > maxBytes) {
        reject(tooLarge());
        answer.destroy();
        return;
      }

      const hash = crypto.createHash('sha256');
      let bytes = 0;
      answer.on('data', (chunk) => {
        if (settled) {
          return;
        }
        bytes += chunk.length;
        if (bytes > maxBytes) {
          reject(tooLarge());
          answer.destroy();
          return;
        }
        try {
          hash.update(chunk);
          writeAll(fd, chunk);
        } catch (error) {
          reject(new Failure(`could not write the download: ${error.message}`));
          answer.destroy();
        }
      });
      answer.on('end', () => {
        if (answer.complete) {
          resolve({ digest: hash.digest(), bytes });
        } else {
          reject(new Failure(`the download from ${place} was cut short`));
        }
      });
    });
  });
}

/**
 * Downloads `url` into the open file `fd` and gives `{ digest, bytes }`:
 * the SHA-256 of what was written, as a `Buffer`, and how much it was.
 *
 * Every URL on the way, the first and each redirect, must pass `checkedUrl`:
 * `https`, never a step down to plain `http`. Throws a `Failure` when the
 * place cannot be reached, answers anything but 200, redirects more than
 * `MAX_REDIRECTS` times, sends nothing for `idleMs` milliseconds, sends more
 * than `maxBytes`, or closes before the whole body arrived. What is in the
 * file then is not a binary: the caller removes it.
 */
async function download({ url, fd, maxBytes = MAX_BYTES, idleMs = IDLE_MS }) {
  let current = checkedUrl(url, null);
  for (let redirects = 0; ; redirects += 1) {
    const answer = await get(current, fd, { maxBytes, idleMs });
    if (answer.location === undefined) {
      return answer;
    }
    if (redirects === MAX_REDIRECTS) {
      throw new Failure(`gave up after ${MAX_REDIRECTS} redirects, the last from ${shown(current)}`);
    }
    current = checkedUrl(answer.location, current);
  }
}

module.exports = { IDLE_MS, MAX_BYTES, MAX_REDIRECTS, download };
