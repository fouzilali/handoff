'use strict';

// Section 9, Install: the wrapper downloads the binary for the platform,
// verifies its SHA-256 checksum and refuses a binary that does not match.
// These tests are about the verified binary and where it is kept.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const { cacheRoot, ensureBinary } = require('../lib/cache.js');
const { Failure } = require('../lib/failure.js');
const { targetFor } = require('../lib/platform.js');
const { parseRelease } = require('../lib/release.js');
const {
  HOST,
  IS_ROOT,
  PATIENCE,
  VERSION,
  filesUnder,
  releaseJson,
  serve,
  sha256,
  standIn,
  standIns,
  temporaryFolder,
} = require('./support/kit.js');

/** The four platforms of section 9, as Node names them. */
const PLATFORMS = [
  ['darwin', 'arm64'],
  ['darwin', 'x64'],
  ['linux', 'x64'],
  ['linux', 'arm64'],
];

/** True where folders and files have the modes of section 9. */
const HAS_MODES = process.platform !== 'win32';

/** The release a package would hold for a server and the files it should serve. */
function releaseOf(server, files) {
  return parseRelease(releaseJson(server.base, files), VERSION);
}

/** Asserts that `promise` fails with a `Failure` that matches `pattern`. */
async function refused(promise, pattern) {
  await assert.rejects(promise, (error) => {
    assert.ok(error instanceof Failure, `not a Failure: ${error && error.stack}`);
    assert.match(error.message, pattern);
    return true;
  });
}

test('each platform gets its own release file, verified, in its own folder', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');

  for (const [platform, arch] of PLATFORMS) {
    const target = targetFor(platform, arch);
    server.requests.length = 0;
    const binary = await ensureBinary({ target, release, root });

    assert.deepEqual(server.requests, [`/${target.file}`], `${platform} ${arch}`);
    assert.equal(binary, path.join(root, VERSION, target.triple, target.binary));
    assert.deepEqual(fs.readFileSync(binary), files.get(target.file));
  }
  assert.deepEqual(filesUnder(root), [
    `${VERSION}/aarch64-apple-darwin/handoff`,
    `${VERSION}/aarch64-unknown-linux-musl/handoff`,
    `${VERSION}/x86_64-apple-darwin/handoff`,
    `${VERSION}/x86_64-unknown-linux-musl/handoff`,
  ]);
});

test('the binary is a file its owner may run, in folders that are the owner\'s alone', { skip: !HAS_MODES, timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const before = process.umask();
  t.after(() => process.umask(before));

  // Whatever the umask is: one that takes nothing away from a new folder,
  // and one that takes everything from the group and the others.
  for (const umask of [0o000, 0o077]) {
    const root = path.join(temporaryFolder(t), 'cache');
    process.umask(umask);
    const binary = await ensureBinary({ target: HOST, release, root });
    process.umask(before);

    assert.equal(fs.statSync(binary).mode & 0o7777, 0o755);
    for (const folder of [root, path.join(root, VERSION), path.dirname(binary)]) {
      assert.equal(fs.statSync(folder).mode & 0o7777, 0o700, folder);
    }
  }
});

test('a download whose checksum does not match is refused and nothing is left behind', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const served = new Map(files);
  served.set(HOST.file, Buffer.concat([files.get(HOST.file), Buffer.from('# one more line\n')]));
  const server = await serve(t, served);
  const root = path.join(temporaryFolder(t), 'cache');

  await refused(
    ensureBinary({ target: HOST, release: releaseOf(server, files), root }),
    new RegExp(
      `^the file from http://127\\.0\\.0\\.1:\\d+/${HOST.file} does not match the checksum this package holds ` +
        `for it \\(expected ${sha256(files.get(HOST.file))}, received ${sha256(served.get(HOST.file))}\\)\\. ` +
        'It was not kept and nothing was run\\.$',
    ),
  );
  assert.deepEqual(server.requests, [`/${HOST.file}`]);
  assert.deepEqual(filesUnder(root), []);
});

test('the checksum that counts is the package\'s, whatever the download place serves beside the file', { timeout: PATIENCE }, async (t) => {
  // The place serves another file, and a checksum file that agrees with it.
  const files = standIns();
  const other = standIn('something else');
  const served = new Map([
    [HOST.file, other],
    ['SHA256SUMS', Buffer.from(`${sha256(other)}  ${HOST.file}\n`)],
    [`${HOST.file}.sha256`, Buffer.from(`${sha256(other)}\n`)],
  ]);
  const server = await serve(t, served);
  const root = path.join(temporaryFolder(t), 'cache');

  await refused(ensureBinary({ target: HOST, release: releaseOf(server, files), root }), /does not match the checksum this package holds/);
  assert.deepEqual(server.requests, [`/${HOST.file}`]);
  assert.deepEqual(filesUnder(root), []);
});

test('a truncated download is refused and nothing is left behind', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const body = files.get(HOST.file);
  let declare = true;
  const server = await serve(t, files, (request, response) => {
    if (declare) {
      // The length of the whole file is declared, and half of it is sent.
      response.writeHead(200, { 'content-length': body.length });
      response.write(body.subarray(0, body.length >> 1), () => response.destroy());
    } else {
      // Half the file, sent as if it were all of it.
      response.writeHead(200).end(body.subarray(0, body.length >> 1));
    }
    return true;
  });
  const root = path.join(temporaryFolder(t), 'cache');
  const release = releaseOf(server, files);

  await refused(ensureBinary({ target: HOST, release, root }), /was cut short/);
  assert.deepEqual(filesUnder(root), []);

  declare = false;
  await refused(ensureBinary({ target: HOST, release, root }), /does not match the checksum/);
  assert.deepEqual(filesUnder(root), []);
});

test('a server that is down is reported and nothing is left behind', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  await server.close();
  const root = path.join(temporaryFolder(t), 'cache');

  await refused(ensureBinary({ target: HOST, release, root }), /^could not reach http:\/\/127\.0\.0\.1:\d+\//);
  assert.deepEqual(filesUnder(root), []);
});

test('a file the package holds no checksum for is not even asked for', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const known = new Map(files);
  known.delete(HOST.file);
  const root = path.join(temporaryFolder(t), 'cache');

  await refused(ensureBinary({ target: HOST, release: releaseOf(server, known), root }), /holds no checksum for/);
  assert.deepEqual(server.requests, []);
  assert.deepEqual(filesUnder(root), []);
});

test('a second run uses the cache and asks the server nothing', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');
  const announced = [];
  const announce = (text) => announced.push(text);

  const first = await ensureBinary({ target: HOST, release, root, announce });
  assert.deepEqual(announced, [`downloading handoff ${VERSION} for ${HOST.triple}`]);
  const second = await ensureBinary({ target: HOST, release, root, announce });
  assert.equal(second, first);
  assert.deepEqual(server.requests, [`/${HOST.file}`]);

  // And with the server gone.
  await server.close();
  assert.equal(await ensureBinary({ target: HOST, release, root, announce }), first);
  assert.equal(announced.length, 1);
});

test('a cached binary that no longer matches is not given back: it is replaced', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');
  const binary = await ensureBinary({ target: HOST, release, root });

  fs.appendFileSync(binary, '# changed after it was verified\n');
  assert.equal(await ensureBinary({ target: HOST, release, root }), binary);
  assert.deepEqual(fs.readFileSync(binary), files.get(HOST.file));
  assert.equal(server.requests.length, 2);

  // An empty file, as a full drive may leave one.
  fs.writeFileSync(binary, '');
  await ensureBinary({ target: HOST, release, root });
  assert.deepEqual(fs.readFileSync(binary), files.get(HOST.file));
  assert.deepEqual(filesUnder(root), [`${VERSION}/${HOST.triple}/${HOST.binary}`]);
});

test('a cached binary that no longer matches is not given back when the server is down either', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');
  const binary = await ensureBinary({ target: HOST, release, root });
  await server.close();

  fs.appendFileSync(binary, '# changed after it was verified\n');
  await refused(ensureBinary({ target: HOST, release, root }), /^could not reach /);
});

test('a cached binary that lost its run permission gets it back, with no download', { skip: !HAS_MODES, timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');
  const binary = await ensureBinary({ target: HOST, release, root });
  const inode = fs.statSync(binary).ino;
  // The file is still the right one, so the server is not needed again.
  await server.close();

  // As a backup restored without its modes leaves the file, or a `chmod`
  // gone wrong. The last one can be run by others, and not by its owner.
  for (const mode of [0o644, 0o600, 0o444, 0o400, 0o655]) {
    fs.chmodSync(binary, mode);
    assert.equal(await ensureBinary({ target: HOST, release, root }), binary);
    assert.equal(fs.statSync(binary).mode & 0o7777, 0o755, `after mode ${mode.toString(8)}`);
  }
  assert.equal(fs.statSync(binary).ino, inode);
  assert.deepEqual(fs.readFileSync(binary), files.get(HOST.file));

  // A file its owner may run is left as it is.
  for (const mode of [0o700, 0o500, 0o755]) {
    fs.chmodSync(binary, mode);
    await ensureBinary({ target: HOST, release, root });
    assert.equal(fs.statSync(binary).mode & 0o7777, mode);
  }
  assert.deepEqual(server.requests, [`/${HOST.file}`]);

  // Only a file that matches gets its run permission back. One that does
  // not match is not run, and so nothing about it is changed.
  fs.chmodSync(binary, 0o644);
  fs.appendFileSync(binary, '# changed after it was verified\n');
  await refused(ensureBinary({ target: HOST, release, root }), /^could not reach /);
  assert.equal(fs.statSync(binary).mode & 0o7777, 0o644);
});

test('a cached binary whose run permission cannot be given back is replaced by a download', { skip: !HAS_MODES, timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');
  const binary = await ensureBinary({ target: HOST, release, root });

  // As if the file in the cache belonged to someone else: its mode cannot
  // be changed. A file this run downloads is its own, and can be.
  let stuck = null;
  const fchmod = fs.fchmodSync;
  t.mock.method(fs, 'fchmodSync', (fd, mode) => {
    if (fs.fstatSync(fd).ino === stuck) {
      throw Object.assign(new Error('EPERM: operation not permitted, fchmod'), { code: 'EPERM' });
    }
    return fchmod(fd, mode);
  });
  const loseRunPermission = () => {
    fs.chmodSync(binary, 0o644);
    stuck = fs.statSync(binary).ino;
  };

  loseRunPermission();
  const old = stuck;
  assert.equal(await ensureBinary({ target: HOST, release, root }), binary);
  assert.notEqual(fs.statSync(binary).ino, old, 'the file that cannot be run was given back');
  assert.equal(fs.statSync(binary).mode & 0o7777, 0o755);
  assert.deepEqual(fs.readFileSync(binary), files.get(HOST.file));
  assert.equal(server.requests.length, 2);
  assert.deepEqual(filesUnder(root), [`${VERSION}/${HOST.triple}/${HOST.binary}`]);

  // And with no server to replace it from, it is not given back to be run.
  loseRunPermission();
  await server.close();
  await refused(ensureBinary({ target: HOST, release, root }), /^could not reach /);
  assert.deepEqual(filesUnder(root), [`${VERSION}/${HOST.triple}/${HOST.binary}`]);
});

test('a cached binary that cannot be read is not given back: it is replaced', { skip: !HAS_MODES || (IS_ROOT && 'root can read any file'), timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');
  const binary = await ensureBinary({ target: HOST, release, root });

  // What cannot be read cannot be shown to match. The last mode lets the
  // owner run the file, but not read it.
  for (const mode of [0o000, 0o200, 0o100]) {
    fs.chmodSync(binary, mode);
    assert.equal(await ensureBinary({ target: HOST, release, root }), binary);
    assert.deepEqual(fs.readFileSync(binary), files.get(HOST.file));
    assert.equal(fs.statSync(binary).mode & 0o7777, 0o755, `after mode ${mode.toString(8)}`);
  }
  assert.equal(server.requests.length, 4);
  assert.deepEqual(filesUnder(root), [`${VERSION}/${HOST.triple}/${HOST.binary}`]);

  // And with no server to replace it from, it is not given back to be run.
  fs.chmodSync(binary, 0o000);
  await server.close();
  await refused(ensureBinary({ target: HOST, release, root }), /^could not reach /);
  assert.equal(fs.statSync(binary).mode & 0o7777, 0o000);
});

test('a binary of the same version from another release is replaced', { timeout: PATIENCE }, async (t) => {
  // The cache is named by version and build. What decides is the checksum.
  const root = path.join(temporaryFolder(t), 'cache');
  const old = new Map([[HOST.file, standIn('an earlier build')]]);
  const oldServer = await serve(t, old);
  const binary = await ensureBinary({ target: HOST, release: releaseOf(oldServer, old), root });
  assert.deepEqual(fs.readFileSync(binary), old.get(HOST.file));

  const files = standIns();
  const server = await serve(t, files);
  assert.equal(await ensureBinary({ target: HOST, release: releaseOf(server, files), root }), binary);
  assert.deepEqual(fs.readFileSync(binary), files.get(HOST.file));
});

test('a cache folder that other users can change is refused', { skip: !HAS_MODES, timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');
  const levels = [root, path.join(root, VERSION), path.join(root, VERSION, HOST.triple)];
  await ensureBinary({ target: HOST, release, root });
  server.requests.length = 0;

  for (const level of levels) {
    for (const mode of [0o777, 0o770, 0o720, 0o702]) {
      fs.chmodSync(level, mode);
      await refused(ensureBinary({ target: HOST, release, root }), /^other users can change the folder .*cannot be trusted/);
    }
    fs.chmodSync(level, 0o700);
  }
  // A folder others may only read is no danger to the binary.
  fs.chmodSync(root, 0o755);
  await ensureBinary({ target: HOST, release, root });

  // A link in the place of the folder could be pointed anywhere.
  const elsewhere = path.join(temporaryFolder(t), 'elsewhere');
  fs.renameSync(levels[2], elsewhere);
  fs.symlinkSync(elsewhere, levels[2]);
  await refused(ensureBinary({ target: HOST, release, root }), /is not a folder/);
  assert.deepEqual(server.requests, []);
});

test('two downloads at once leave one whole binary and no other file', { timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');

  const binaries = await Promise.all(
    [1, 2, 3, 4].map(() => ensureBinary({ target: HOST, release, root })),
  );
  assert.equal(new Set(binaries).size, 1);
  assert.deepEqual(fs.readFileSync(binaries[0]), files.get(HOST.file));
  assert.deepEqual(filesUnder(root), [`${VERSION}/${HOST.triple}/${HOST.binary}`]);
});

test('the cache folder follows each platform\'s convention', () => {
  assert.equal(cacheRoot('darwin', {}, '/Users/ada'), '/Users/ada/Library/Caches/handoffmd-cli');
  // macOS has no XDG folders: the variable is not looked at there.
  assert.equal(cacheRoot('darwin', { XDG_CACHE_HOME: '/x' }, '/Users/ada'), '/Users/ada/Library/Caches/handoffmd-cli');

  assert.equal(cacheRoot('linux', {}, '/home/ada'), '/home/ada/.cache/handoffmd-cli');
  assert.equal(cacheRoot('linux', { XDG_CACHE_HOME: '/var/cache/ada' }, '/home/ada'), '/var/cache/ada/handoffmd-cli');
  // The XDG specification: a path that is not absolute is ignored.
  assert.equal(cacheRoot('linux', { XDG_CACHE_HOME: 'cache' }, '/home/ada'), '/home/ada/.cache/handoffmd-cli');
  assert.equal(cacheRoot('linux', { XDG_CACHE_HOME: '' }, '/home/ada'), '/home/ada/.cache/handoffmd-cli');
  assert.equal(cacheRoot('freebsd', {}, '/home/ada'), '/home/ada/.cache/handoffmd-cli');

  // No release holds a Windows binary in v1, and the wrapper stops on
  // Windows before it looks for its cache. The convention is there for a
  // later version (section 9, Install).
  assert.equal(
    cacheRoot('win32', { LOCALAPPDATA: 'C:\\Users\\ada\\AppData\\Local' }, 'C:\\Users\\ada'),
    'C:\\Users\\ada\\AppData\\Local\\handoffmd-cli',
  );
  assert.equal(cacheRoot('win32', {}, 'C:\\Users\\ada'), 'C:\\Users\\ada\\AppData\\Local\\handoffmd-cli');
});

test('a folder above the cache that other users can rename entries in is refused', { skip: !HAS_MODES, timeout: PATIENCE }, async (t) => {
  // Section 9, Install: the binary that is run is the one that was checked.
  // In a folder that others may write to without the sticky bit, they can
  // rename the cache away after the check and put a tree of their own at
  // the same path before the binary is started.
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const above = path.join(temporaryFolder(t), 'above');
  fs.mkdirSync(above, { mode: 0o700 });
  const root = path.join(above, 'cache');
  await ensureBinary({ target: HOST, release, root });
  server.requests.length = 0;

  // A folder its group may write to is refused whichever group that is:
  // here it is this user's own, which on macOS is `staff`, the group of
  // every account on the machine.
  for (const mode of [0o777, 0o775, 0o770, 0o722, 0o702]) {
    fs.chmodSync(above, mode);
    await refused(
      ensureBinary({ target: HOST, release, root }),
      /^other users can rename or replace entries in the folder .*above, which holds the cache .*cannot be trusted/,
    );
  }
  // The same for a group-writable folder that belongs to root.
  if (!IS_ROOT) {
    fs.chmodSync(above, 0o775);
    const statSync = fs.statSync;
    const rootOwned = t.mock.method(fs, 'statSync', (target, ...rest) => {
      const status = statSync(target, ...rest);
      if (target === above) {
        return Object.assign(Object.create(Object.getPrototypeOf(status)), status, {
          uid: 0,
          gid: process.getgid(),
        });
      }
      return status;
    });
    try {
      await refused(
        ensureBinary({ target: HOST, release, root }),
        /^other users can rename or replace entries in the folder .*above, which holds the cache .*cannot be trusted/,
      );
    } finally {
      rootOwned.mock.restore();
    }
  }
  // The sticky bit keeps others from renaming what is not theirs, as on /tmp.
  fs.chmodSync(above, 0o1777);
  await ensureBinary({ target: HOST, release, root });
  fs.chmodSync(above, 0o755);
  await ensureBinary({ target: HOST, release, root });

  // The same folder reached through a link is refused all the same.
  fs.chmodSync(above, 0o777);
  const link = path.join(temporaryFolder(t), 'link');
  fs.symlinkSync(above, link);
  await refused(ensureBinary({ target: HOST, release, root: path.join(link, 'cache') }), /^other users can rename/);
  fs.chmodSync(above, 0o700);
  assert.deepEqual(server.requests, []);
});

test('a folder above the cache that the user\'s own primary group can write is refused', { skip: !HAS_MODES, timeout: PATIENCE }, async (t) => {
  // Section 9, Install: a cache under a folder that another user can rename
  // entries in is refused. A group that is this user's primary group is not
  // this user's alone: on macOS it is `staff`, which every account is in,
  // and the wrapper cannot tell who else is in a group. So a folder its
  // group may write to counts as shared, also when it is a new cache with
  // nothing in it yet.
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const above = path.join(temporaryFolder(t), 'xdg-cache');
  fs.mkdirSync(above, { mode: 0o755 });
  fs.chownSync(above, process.getuid(), process.getgid());

  const root = path.join(above, 'handoffmd-cli');
  for (const mode of [0o775, 0o770]) {
    fs.chmodSync(above, mode);
    await refused(
      ensureBinary({ target: HOST, release, root }),
      /^other users can rename or replace entries in the folder .*xdg-cache, which holds the cache .*cannot be trusted/,
    );
    assert.deepEqual(fs.readdirSync(above), []);
  }
  assert.deepEqual(server.requests, []);

  // Made the user's alone, it holds the cache.
  fs.chmodSync(above, 0o755);
  const binary = await ensureBinary({ target: HOST, release, root });
  assert.deepEqual(fs.readFileSync(binary), files.get(HOST.file));
});

test('a failed check above the cache leaves no empty directories behind', { skip: !HAS_MODES, timeout: PATIENCE }, async (t) => {
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const above = path.join(temporaryFolder(t), 'shared-above');
  fs.mkdirSync(above, { mode: 0o755 });
  fs.chmodSync(above, 0o777);

  for (const root of [path.join(above, 'handoffmd-cli'), path.join(above, 'nested', 'handoffmd-cli')]) {
    await refused(
      ensureBinary({ target: HOST, release, root }),
      /^other users can rename or replace entries in the folder .*shared-above, which holds the cache .*cannot be trusted/,
    );
    assert.deepEqual(fs.readdirSync(above), []);
  }
  assert.deepEqual(server.requests, []);
});

test('a download left behind by a wrapper that was killed is removed by a later run', { timeout: PATIENCE }, async (t) => {
  // A kill that cannot be caught (SIGKILL, a power loss) leaves the
  // temporary file of a download. A later run removes those that no
  // wrapper can still be writing: a download that sends nothing for its
  // idle limit gives up, so a file that has not changed for an hour is a
  // leftover.
  const files = standIns();
  const server = await serve(t, files);
  const release = releaseOf(server, files);
  const root = path.join(temporaryFolder(t), 'cache');
  const binary = await ensureBinary({ target: HOST, release, root });
  const folder = path.dirname(binary);

  const old = new Date(Date.now() - 2 * 60 * 60 * 1000);
  const left = path.join(folder, '.download-0123456789abcdef');
  fs.writeFileSync(left, Buffer.alloc(65536), { mode: 0o600 });
  fs.utimesSync(left, old, old);
  // One that changed a moment ago may be another wrapper's download.
  const fresh = path.join(folder, '.download-fedcba9876543210');
  fs.writeFileSync(fresh, 'half a file', { mode: 0o600 });
  // Nothing else in the folder is touched.
  const other = path.join(folder, 'notes');
  fs.writeFileSync(other, 'kept');
  fs.utimesSync(other, old, old);

  // Also on a run that finds the binary in the cache and downloads nothing.
  await ensureBinary({ target: HOST, release, root });
  assert.deepEqual(server.requests, [`/${HOST.file}`]);
  assert.deepEqual(filesUnder(root), [
    `${VERSION}/${HOST.triple}/.download-fedcba9876543210`,
    `${VERSION}/${HOST.triple}/${HOST.binary}`,
    `${VERSION}/${HOST.triple}/notes`,
  ].sort());
});
