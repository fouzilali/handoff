#!/usr/bin/env node
'use strict';

// The `handoff` command of the npm package `@handoffmd/cli` (section 9,
// Install). It downloads the handoff binary for this machine once, verifies
// it against the checksum inside this package on every run, and runs it with
// the arguments given.
//
// Nothing is downloaded when the package is installed: the package has no
// install script. An install script runs before anyone has asked for
// anything, with the rights of whoever installs, also when the package is
// only a dependency of something else. Many setups turn such scripts off,
// and a wrapper that relied on one would then have no binary. Downloading on
// the first run is one path for every setup. It happens when a person or an
// agent tool has asked for `handoff`, and a failure is reported by the
// command they ran.

const { main, packageRoot } = require('../lib/main.js');

main(packageRoot, process.argv.slice(2));
