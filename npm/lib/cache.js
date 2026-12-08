'use strict';

// Section 9, Install: the wrapper downloads the binary for the platform and
// verifies its SHA-256 checksum, and refuses a binary that does not match.
//
// Where the binary is kept between runs: in a folder of the wrapper's own in
// the user's cache folder, one folder for each version and build:
//
//   macOS    ~/Library/Caches/handoffmd-cli/<version>/<triple>/handoff
//   Linux    $XDG_CACHE_HOME/handoffmd-cli/... (or ~/.cache/handoffmd-cli/...)
//   Windows  %LOCALAPPDATA%\handoffmd-cli\...
//
// No release holds a Windows binary in v1, and on Windows the wrapper stops
// before it comes here (platform.js). What this file does for Windows is
// there for a later version (section 9, Install).
//
// Why there:
//
// - Not in the package's own folder. Under `npx` that folder is in npm's
//   cache, which npm may empty or rebuild at any time, and after a global
//   install it may belong to another user. A cache of the wrapper's own
//   means `npx -y @handoffmd/cli mcp` needs no download when npm has
//   unpacked the package again.
// - Not in `~/.handoff`. That folder is the client's (section 9, Local
//   files): `init` creates it and checks it, `doctor` knows every file it
//   may hold, and `HANDOFF_HOME` may move it. `init` copies the binary it is
//   run as to `bin/handoff` there, so after `init` this cache is only what
//   the wrapper itself runs.
// - It is a cache: deleting it costs one download and nothing else.
//
// The file in the cache is trusted no more than a download. Every run reads
// it and compares its SHA-256 with the one in the package before it is run.

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const { download } = require('./download.js');
const { Failure } = require('./failure.js');
const { shown } = require('./release.js');

/** The name of the wrapper's folder in the user's cache folder. */
const FOLDER = 'handoffmd-cli';

/** The signals that end the wrapper, on which a download is cleaned up. */
const ENDING = ['SIGINT', 'SIGTERM', 'SIGHUP'];

/** The mode of a verified binary: its owner may change it, everyone may run it. */
const BINARY_MODE = 0o755;

/** How the temporary file of a download is named: this, then 16 hex digits. */
const DOWNLOADING = '.download-';

/**
 * How long a temporary file must have been left unchanged before a later run
 * takes it for a leftover. A download that sends nothing for its idle limit
 * (30 seconds, and as long again for each redirect) gives up and removes its
 * file, so no download still under way leaves its file unchanged this long.
 */
const LEFTOVER_MS = 60 * 60 * 1000;

/**
 * The wrapper's cache folder for a platform, given the environment and the
 * user's home folder. It follows each platform's own convention.
 */
function cacheRoot(platform, env, home) {
  if (platform === 'win32') {
    const local = env.LOCALAPPDATA || path.win32.join(home, 'AppData', 'Local');
    return path.win32.join(local, FOLDER);
  }
  if (platform === 'darwin') {
    return path.posix.join(home, 'Library', 'Caches', FOLDER);
  }
  // The XDG base directory specification: a value that is not an absolute
  // path is ignored.
  const xdg = env.XDG_CACHE_HOME;
  const caches = xdg && path.posix.isAbsolute(xdg) ? xdg : path.posix.join(home, '.cache');
  return path.posix.join(caches, FOLDER);
}

/**
 * Refuses a folder that someone else could change: one that is a link, that
 * belongs to another user, or that its group or everyone may write to. A
 * binary in such a folder could be replaced between its check and its run.
 */
function refuseShared(folder) {
  if (typeof process.getuid !== 'function') {
    // Windows: the folder is in the user's profile, which is the user's alone.
    return;
  }
  const status = fs.lstatSync(folder);
  if (!status.isDirectory()) {
    throw new Failure(`${folder} is not a folder, so no binary can be kept there. Remove it.`);
  }
  if (status.uid !== process.getuid() || (status.mode & 0o022) !== 0) {
    throw new Failure(
      `other users can change the folder ${folder}, so a binary kept there cannot be ` +
        'trusted. Make it yours alone (mode 700), or remove it.',
    );
  }
}

/** `/a/b/c` gives `/`, `/a`, `/a/b` and `/a/b/c`. */
function prefixes(folder) {
  const found = [];
  for (let at = folder; ; at = path.dirname(at)) {
    found.unshift(at);
    if (path.dirname(at) === at) {
      return found;
    }
  }
}

/**
 * Refuses a cache root that someone else could swap out from above: one
 * that lies under a folder whose entries another user can rename or
 * replace. That is a folder that belongs to a user other than this one or
 * root, or that its group or everyone may write to without the sticky bit
 * (which, as on /tmp, keeps others from renaming what is not theirs).
 *
 * Whose group it is makes no difference. A user's primary group is not
 * that user's alone: on macOS it is `staff`, which every account on the
 * machine is in, and nothing here can tell who else is in a group.
 *
 * Every existing folder on the way to the root is looked at, both as the
 * path is written and as its links resolve, so a link does not hide a
 * shared folder.
 */
function refuseSharedAbove(root) {
  if (typeof process.getuid !== 'function') {
    // Windows: the folder is in the user's profile, which is the user's alone.
    return;
  }
  const user = process.getuid();
  let above = path.dirname(root);
  let realAbove;
  for (;;) {
    try {
      realAbove = fs.realpathSync(above);
      break;
    } catch (error) {
      if (error.code !== 'ENOENT') {
        throw error;
      }
      const parent = path.dirname(above);
      if (parent === above) {
        realAbove = above;
        break;
      }
      above = parent;
    }
  }
  const folders = new Set([...prefixes(above), ...prefixes(realAbove)]);
  for (const folder of folders) {
    const status = fs.statSync(folder);
    const owned = status.uid === user || status.uid === 0;
    const shared = (status.mode & 0o022) !== 0 && (status.mode & 0o1000) === 0;
    if (!owned || shared) {
      throw new Failure(
        `other users can rename or replace entries in the folder ${folder}, which holds the cache ` +
          `${root}, so a binary kept there cannot be trusted. Keep the cache in a folder that only ` +
          'you can change.',
      );
    }
  }
}

/**
 * Creates the folder of one build, `<root>/<version>/<triple>`, with mode
 * 0700, and gives its path. Each of the three folders is checked with
 * `refuseShared`, and the folders above them with `refuseSharedAbove`
 * before anything is created.
 */
function buildFolder(root, version, triple) {
  refuseSharedAbove(root);
  const folders = [root, path.join(root, version), path.join(root, version, triple)];
  for (const folder of folders) {
    fs.mkdirSync(folder, { recursive: true, mode: 0o700 });
    if (folder === root) {
      refuseSharedAbove(root);
    }
    refuseShared(folder);
  }
  return folders[2];
}

/**
 * Removes from the build folder `folder` the temporary files of downloads
 * that a wrapper left behind when it was killed in a way it could not see
 * (SIGKILL, a power loss): those not changed for `LEFTOVER_MS`. Nothing
 * else is touched, and a file that cannot be removed is left where it is.
 */
function removeLeftovers(folder) {
  let names;
  try {
    names = fs.readdirSync(folder);
  } catch {
    return;
  }
  const before = Date.now() - LEFTOVER_MS;
  for (const name of names) {
    if (!name.startsWith(DOWNLOADING)) {
      continue;
    }
    const file = path.join(folder, name);
    try {
      const status = fs.lstatSync(file);
      if (status.isFile() && status.mtimeMs < before) {
        fs.unlinkSync(file);
      }
    } catch {
      // Gone already, or not ours to remove: either way it is not run.
    }
  }
}

/** The SHA-256 of the open file `fd`, read from where it stands to its end. */
function digestOf(fd) {
  const hash = crypto.createHash('sha256');
  const buffer = Buffer.allocUnsafe(1024 * 1024);
  for (;;) {
    const read = fs.readSync(fd, buffer, 0, buffer.length, null);
    if (read === 0) {
      return hash.digest();
    }
    hash.update(buffer.subarray(0, read));
  }
}

/** True when a digest is the one `expected` names in hex. */
function same(digest, expected) {
  return crypto.timingSafeEqual(digest, Buffer.from(expected, 'hex'));
}

/**
 * True when the owner of the open file `fd` may run it, after giving the
 * file that permission back if it has lost it. `status` is what `fstat`
 * says of the file.
 *
 * A binary in the cache can lose its run permission while its bytes stay
 * the right ones: a backup restored without modes does that, and so does a
 * `chmod` gone wrong. Given back as it is, it would fail to start on every
 * run until someone deleted the cache. So it gets the mode a download gives
 * it. Where that is refused, the file is not this user's to change: the
 * answer is false, and the caller downloads the binary again, which puts a
 * file of the user's own in its place.
 *
 * On Windows a file has no run permission to lose.
 */
function runnable(fd, status) {
  if (process.platform === 'win32' || (status.mode & 0o100) !== 0) {
    return true;
  }
  try {
    fs.fchmodSync(fd, BINARY_MODE);
    return true;
  } catch {
    return false;
  }
}

/**
 * True when `file` exists, its SHA-256 is `expected`, and it can be run:
 * see `runnable`. The file is opened once, so the mode looked at, and
 * changed, is that of the very bytes that were compared.
 *
 * A file this user may not read cannot be shown to match. Like one that
 * does not match, it is not run, and the caller replaces it.
 */
function verifies(file, expected) {
  let fd;
  try {
    fd = fs.openSync(file, 'r');
  } catch (error) {
    if (error.code === 'ENOENT' || error.code === 'EACCES') {
      return false;
    }
    throw error;
  }
  try {
    const status = fs.fstatSync(fd);
    return status.isFile() && same(digestOf(fd), expected) && runnable(fd, status);
  } finally {
    fs.closeSync(fd);
  }
}

/**
 * Runs `discard` if one of the signals that end the wrapper arrives, and
 * then lets the signal end the wrapper. Gives the function that stops this.
 */
function onEnding(discard) {
  const listeners = ENDING.map((signal) => {
    const listener = () => {
      discard();
      stop();
      process.kill(process.pid, signal);
    };
    process.on(signal, listener);
    return [signal, listener];
  });
  function stop() {
    for (const [signal, listener] of listeners) {
      process.removeListener(signal, listener);
    }
  }
  return stop;
}

/**
 * Downloads `url` and puts it at `binary`, only if its SHA-256 is `expected`.
 *
 * The bytes go to a temporary file in the same folder, which nobody can run
 * (mode 0600). Only a file that matches gets mode 0755 and is renamed to
 * `binary`, so `binary` is never half a file and never an unverified one.
 * On any failure, and when the wrapper is interrupted, the temporary file is
 * removed.
 */
async function fetchVerified({ url, expected, binary, limits }) {
  const suffix = crypto.randomBytes(8).toString('hex');
  const temporary = path.join(path.dirname(binary), `${DOWNLOADING}${suffix}`);
  let fd = fs.openSync(temporary, 'wx', 0o600);
  const discard = () => {
    try {
      if (fd !== null) {
        fs.closeSync(fd);
        fd = null;
      }
    } catch {
      // The file is removed all the same.
    }
    try {
      fs.unlinkSync(temporary);
    } catch {
      // It is already gone.
    }
  };
  const stop = onEnding(discard);
  try {
    const { digest } = await download({ url, fd, ...limits });
    if (!same(digest, expected)) {
      throw new Failure(
        `the file from ${shown(new URL(url))} does not match the checksum this package ` +
          `holds for it (expected ${expected}, received ${digest.toString('hex')}). ` +
          'It was not kept and nothing was run.',
      );
    }
    fs.fsyncSync(fd);
    fs.fchmodSync(fd, BINARY_MODE);
    fs.closeSync(fd);
    fd = null;
    fs.renameSync(temporary, binary);
  } catch (error) {
    discard();
    throw error;
  } finally {
    stop();
  }
}

/**
 * Gives the path of a verified binary for `target`, downloading it first
 * when the cache does not hold one.
 *
 * - `target`: the build, from `targetFor`
 * - `release`: what the release wrote into the package, from `readRelease`
 * - `root`: the wrapper's cache folder, from `cacheRoot`
 * - `announce(text)`: called with one line before a download starts
 * - `limits`: `{ maxBytes, idleMs }` for the download, both optional
 *
 * The file at the path given back was read from the drive and matched the
 * checksum in the package during this call, and its owner may run it. A
 * file in the cache that does not match is not run: it is replaced by a
 * download that does. One that matches but has lost its run permission
 * gets it back, or is replaced where that is refused. Throws a `Failure`
 * when no matching binary can be had.
 */
async function ensureBinary({ target, release, root, announce = () => {}, limits = {} }) {
  const expected = release.checksumOf(target.file);
  const folder = buildFolder(root, release.version, target.triple);
  removeLeftovers(folder);
  const binary = path.join(folder, target.binary);
  if (verifies(binary, expected)) {
    return binary;
  }
  announce(`downloading handoff ${release.version} for ${target.triple}`);
  try {
    await fetchVerified({ url: release.urlOf(target.file), expected, binary, limits });
  } catch (error) {
    // Another wrapper may have put the binary there meanwhile. On Windows
    // its copy cannot be replaced while it runs, and need not be.
    if (verifies(binary, expected)) {
      return binary;
    }
    throw error;
  }
  if (!verifies(binary, expected)) {
    throw new Failure(`${binary} changed right after it was verified. Nothing was run.`);
  }
  return binary;
}

module.exports = { cacheRoot, ensureBinary };
