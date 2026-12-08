'use strict';

// Section 9: the wrapper runs `handoff init`, and agent tools may start the
// MCP server as `npx -y @handoffmd/cli mcp`. So the wrapper hands its
// arguments to the binary and then stays out of the way: the binary has the
// wrapper's own standard input, output and error, the signals the wrapper
// gets, and the last word on the exit status.

const { spawn } = require('node:child_process');
const os = require('node:os');

const { Failure } = require('./failure.js');

/**
 * The signals passed on to the binary. A terminal sends its own (Ctrl-C) to
 * the binary as well, which may then get one twice. A signal sent to the
 * wrapper alone, as an agent tool does to stop its MCP server, reaches the
 * binary only because it is passed on.
 */
const PASSED_ON = ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGQUIT'];

/**
 * On Windows there are no signals to pass on, and "sending" one ends the
 * binary at once. The console gives Ctrl-C and Ctrl-Break to the binary
 * itself, so the wrapper only has to outlive it.
 *
 * No release holds a Windows binary in v1, and the wrapper stops on Windows
 * before it runs anything (platform.js). This is there for a later version.
 */
const SAT_OUT = ['SIGINT', 'SIGBREAK'];

/**
 * How long Node may take to end by itself once nothing is left to wait for.
 * It takes no time at all; this is for something that keeps Node running
 * that should not.
 */
const GRACE_MS = 5000;

/**
 * Ends the wrapper with `status`, by letting Node end by itself and not
 * with `process.exit()`.
 *
 * On Node 26, `process.exit()` right after a download sometimes never
 * returned: Node, shutting down, waited for a V8 worker thread that was
 * waiting for a garbage collection that a process on its way out never
 * runs. A Node that ends by itself tears V8 down first, and no run of
 * tests/terminal.test.js has hung that way.
 *
 * Should something still hold Node, `process.exit()` is the way out after
 * all, once `GRACE_MS` have passed. The timer itself holds nothing.
 */
function end(status) {
  process.exitCode = status;
  setTimeout(() => process.exit(status), GRACE_MS).unref();
}

/**
 * Runs `binary` with `args` and ends this process the way the binary ends:
 * with its exit status, or by the signal that ended it.
 *
 * The binary inherits standard input, output and error as they are. The
 * wrapper never reads or writes them here, which is what keeps the
 * standard output of `handoff mcp` the binary's alone (section 10).
 *
 * `fail(failure)` is called when the binary cannot be started.
 */
function run(binary, args, fail) {
  const windows = process.platform === 'win32';
  let child = null;

  // The wrapper listens before the binary exists. A binary can be running
  // and have said so before `spawn` returns here, and a signal that came in
  // that moment would end the wrapper alone and leave the binary behind.
  // A listener is only ever called later, when `child` is set.
  const listeners = (windows ? SAT_OUT : PASSED_ON).map((signal) => {
    const listener = windows ? () => {} : () => child.kill(signal);
    process.on(signal, listener);
    return [signal, listener];
  });
  const stopListening = () => {
    for (const [signal, listener] of listeners) {
      process.removeListener(signal, listener);
    }
  };
  try {
    child = spawn(binary, args, { stdio: 'inherit' });
  } catch (error) {
    stopListening();
    throw error;
  }

  let ended = false;
  child.on('error', (error) => {
    // A signal that could not be passed on is also reported here, while the
    // binary runs on. Only a binary that never started ends the wrapper.
    if (ended || child.pid !== undefined) {
      return;
    }
    ended = true;
    stopListening();
    fail(new Failure(`could not start ${binary}: ${error.message}`));
  });
  child.on('exit', (status, signal) => {
    if (ended) {
      return;
    }
    ended = true;
    stopListening();
    if (signal === null) {
      end(status);
      return;
    }
    // End the same way, so whoever started the wrapper sees what it would
    // have seen of the binary. Nothing listens for the signal any more.
    const number = os.constants.signals[signal] || 0;
    try {
      process.kill(process.pid, signal);
    } catch {
      process.exit(128 + number);
    }
    // Reached only if the signal does not end a process that does not
    // handle it: the status a shell reports for such an end.
    setTimeout(() => process.exit(128 + number), 2000);
  });
}

module.exports = { end, run };
