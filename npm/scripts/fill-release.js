#!/usr/bin/env node
'use strict';

// Section 9, Install: each release publishes checksums, and the npm wrapper
// refuses a binary that does not match.
//
// This is the one step a release takes before it publishes the package: it
// writes `release.json`, the file that holds where the release's files are
// downloaded from and the SHA-256 of each.
//
//   node scripts/fill-release.js --download-base <URL> --checksums <file>
//
//     <URL>   where the four release files are served: the file named
//             handoff-<triple> is downloaded from <URL>/handoff-<triple>.
//     <file>  the checksums the release publishes, as `sha256sum` or
//             `shasum -a 256` writes them: one line for each file, the
//             checksum, white space, and the file's name. It must name all
//             four release files. Lines for other files are passed over.
//
//   node scripts/fill-release.js --check
//
//     Checks that `release.json` is filled in for this version of the
//     package, with an https download place and all four checksums. It runs
//     before every `npm publish` (the `prepublishOnly` script), so a package
//     that could not verify a binary is never published.
//
// The script is not part of the published package.

const fs = require('node:fs');
const path = require('node:path');

const { Failure } = require('../lib/failure.js');
const { RELEASE_FILES } = require('../lib/platform.js');
const { checkedUrl, packageVersion, parseRelease, readRelease } = require('../lib/release.js');

/** The folder of the package this script belongs to. */
const ROOT = path.join(__dirname, '..');

const USAGE =
  'usage: node scripts/fill-release.js --download-base <URL> --checksums <file>\n' +
  '       node scripts/fill-release.js --check';

/** One line of a checksum file: the checksum, white space, an optional `*`, the name. */
const LINE = /^([0-9A-Fa-f]{64})[ \t]+\*?(.+)$/;

/**
 * Reads the text of a checksum file and gives the checksum of each of the
 * four release files, by name. A name may come with a folder in front,
 * which is dropped. Throws a `Failure` when a release file is missing or is
 * named twice with two checksums.
 */
function readChecksums(text) {
  const found = new Map();
  for (const line of text.split(/\r?\n/)) {
    const match = LINE.exec(line);
    if (match === null) {
      continue;
    }
    const name = match[2].split(/[\\/]/).pop();
    if (!RELEASE_FILES.includes(name)) {
      continue;
    }
    const checksum = match[1].toLowerCase();
    if (found.has(name) && found.get(name) !== checksum) {
      throw new Failure(`the checksum file names ${name} twice, with two checksums`);
    }
    found.set(name, checksum);
  }
  const missing = RELEASE_FILES.filter((name) => !found.has(name));
  if (missing.length > 0) {
    throw new Failure(`the checksum file holds no checksum for ${missing.join(', ')}`);
  }
  return found;
}

/** Writes `release.json` for a download place and the text of a checksum file. */
function fill(base, checksumText) {
  // Refused here with its own reason: an empty one would read as "not filled in".
  checkedUrl(base, null);
  const checksums = readChecksums(checksumText);
  const sha256 = {};
  for (const name of RELEASE_FILES) {
    sha256[name] = checksums.get(name);
  }
  const version = packageVersion(ROOT);
  const text = `${JSON.stringify({ version, download_base: base, sha256 }, null, 2)}\n`;
  // What is written must be what the wrapper accepts.
  parseRelease(text, version);

  const file = path.join(ROOT, 'release.json');
  const temporary = `${file}.tmp-${process.pid}`;
  fs.writeFileSync(temporary, text);
  fs.renameSync(temporary, file);
  return { version, file };
}

/** Checks that `release.json` is fit to be published. */
function check() {
  const release = readRelease(ROOT);
  if (!release.base.startsWith('https://')) {
    throw new Failure(
      `release.json names ${release.base} as the download place. A published package downloads over https.`,
    );
  }
  for (const name of RELEASE_FILES) {
    // Throws when the file has no checksum.
    release.checksumOf(name);
  }
  return release;
}

/** Reads the value that follows `name` among the arguments. */
function valueOf(args, name) {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
}

function main(args) {
  try {
    if (args.length === 1 && args[0] === '--check') {
      const release = check();
      process.stdout.write(
        `release.json is filled in for ${release.version}: ${release.base}, ${RELEASE_FILES.length} checksums\n`,
      );
      return;
    }
    const base = valueOf(args, '--download-base');
    const checksums = valueOf(args, '--checksums');
    if (args.length !== 4 || base === undefined || checksums === undefined) {
      throw new Failure(USAGE);
    }
    const { version, file } = fill(base, fs.readFileSync(checksums, 'utf8'));
    process.stdout.write(`wrote ${file} for ${version}\n`);
  } catch (error) {
    process.stderr.write(`fill-release: ${error instanceof Error ? error.message : String(error)}\n`);
    process.exitCode = 1;
  }
}

main(process.argv.slice(2));
