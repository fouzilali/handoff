// handoff's extension for Pi: it tells an open Pi session that handoff
// messages wait (handoff.md specification, section 10, Notices, item 6).
//
// `handoff init` installs this file as `extensions/handoff.js` in Pi's agent
// directory, with the line that sets HANDOFF below filled in. In each
// interactive Pi session it runs `handoff notify --for pi` when the session
// starts and whenever the folder of the notices changes, and puts what that
// prints into the session, so that an idle session starts a turn.
//
// Every rule of what is said, and to which session, is in `handoff notify`.
// This file adds none. It keeps no secret, reads no message and no notice,
// calls no handoff tool and writes no file. It needs nothing but Node's own
// modules.

import { spawn } from "node:child_process";
import { unwatchFile, watchFile } from "node:fs";

// What `handoff init` writes in place of `null`: the installed handoff
// binary, the variables it is started with (HANDOFF_HOME for a folder that
// is not the default one), and the folder of the notices. In the copy that
// is kept in handoff's repository it is `null`, and the extension does
// nothing.
const HANDOFF = null;

// How often the folder of the notices is looked at, in milliseconds. A look
// is one `stat` of the folder, which also sees a folder that is made after
// the session started.
const LOOK_EVERY = 1000;

// How long one run of `handoff notify` may take, in milliseconds. It ends in
// a fraction of a second.
const RUN_LIMIT = 10000;

// The most bytes that are taken from one run. `notify --for pi` prints one
// short line.
const OUTPUT_LIMIT = 65536;

export default function handoff(pi) {
  // The watch of the session that runs, or `null`.
  let watch = null;

  // Ends the watch: no further run starts, a run that has not ended is
  // stopped, and nothing more is put into the session.
  const stop = () => {
    if (watch === null) {
      return;
    }
    const ending = watch;
    watch = null;
    ending.stopped = true;
    unwatchFile(HANDOFF.notices, ending.changed);
    if (ending.child !== null) {
      ending.child.kill();
    }
  };

  // One run of `handoff notify --for pi`, or one more after the run that has
  // not ended yet: never two at once.
  const run = (current) => {
    if (current.stopped) {
      return;
    }
    if (current.child !== null) {
      current.again = true;
      return;
    }
    current.again = false;
    const env = { ...process.env, ...HANDOFF.env };
    if (!Object.hasOwn(HANDOFF.env ?? {}, "HANDOFF_HOME")) {
      delete env.HANDOFF_HOME;
    }
    let child;
    try {
      child = spawn(HANDOFF.command, ["notify", "--for", "pi"], {
        env,
        stdio: ["pipe", "pipe", "ignore"],
        timeout: RUN_LIMIT,
        windowsHide: true,
      });
    } catch {
      return;
    }
    current.child = child;
    const chunks = [];
    let size = 0;
    let tooMuch = false;
    let ended = false;
    const end = (code, signal) => {
      if (ended) {
        return;
      }
      ended = true;
      current.child = null;
      if (current.stopped) {
        return;
      }
      const text = Buffer.concat(chunks).toString("utf8").replace(/\n+$/, "");
      if (code === 0 && signal === null && !tooMuch && text !== "") {
        try {
          pi.sendMessage(
            { customType: "handoff", content: text, display: true },
            { triggerTurn: true, deliverAs: "followUp" },
          );
        } catch {
          // A session that is being replaced takes nothing more.
        }
      }
      if (current.again) {
        run(current);
      }
    };
    child.stdout.on("data", (chunk) => {
      size += chunk.length;
      if (size > OUTPUT_LIMIT) {
        tooMuch = true;
        child.kill();
        return;
      }
      chunks.push(chunk);
    });
    // A program that could not be started ends here. Any other error is
    // followed by `close`.
    child.on("error", () => {
      if (child.pid === undefined) {
        end(null, null);
      }
    });
    child.on("close", (code, signal) => end(code, signal));
    // `notify` reads its input only when a message waits, and may have
    // ended before it is written.
    child.stdin.on("error", () => {});
    child.stdin.end(current.input);
  };

  pi.on("session_start", (_event, ctx) => {
    stop();
    // Only a session a person works in at Pi's own terminal. In print, JSON
    // and RPC mode a turn the extension started would get in the way of the
    // prompt that the person or a program gives.
    if (HANDOFF === null || ctx.mode !== "tui") {
      return;
    }
    const id = ctx.sessionManager.getSessionId();
    if (typeof id !== "string" || id === "") {
      return;
    }
    const current = {
      stopped: false,
      child: null,
      again: false,
      input: JSON.stringify({ session_id: id, cwd: ctx.cwd }),
      changed: null,
    };
    current.changed = () => run(current);
    watch = current;
    watchFile(
      HANDOFF.notices,
      { interval: LOOK_EVERY, persistent: false },
      current.changed,
    );
    run(current);
  });

  pi.on("session_shutdown", () => {
    stop();
  });
}
