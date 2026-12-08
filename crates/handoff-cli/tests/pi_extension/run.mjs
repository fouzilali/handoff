// Runs handoff's extension for Pi without Pi (specification, section 10,
// Notices, item 6).
//
//   node run.mjs <plan.json>
//
// The plan is a list of scenarios. Each names a copy of the extension as
// `handoff init` writes it, with a stand-in for the `handoff` binary in its
// folder, and the steps to play: a session that starts or ends, files that
// appear in the folder of the notices, waits. The extension is imported and
// run as it is, against the stand-in below for the part of Pi's extension
// API it may use: `pi.on` and `pi.sendMessage`. Anything else it reached for
// would be missing, and the scenario would fail.
//
// What each scenario saw is written to standard output as JSON: every
// message the extension put into the session, with its options, the steps
// that waited in vain, and every error that reached the top of Node. What
// the stand-in binary was run with, it writes into the folder itself. The
// Rust test that started this reads both and decides.
//
// What this proves and what it does not: it proves what the extension does
// with the API that Pi's documentation describes. That Pi itself calls the
// extension so, and starts a turn with the message, is what section 10
// says of a run of Pi, and no test here can show it.

import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const errors = [];
process.on("uncaughtException", (error) => {
  errors.push(String(error?.stack ?? error));
});
process.on("unhandledRejection", (error) => {
  errors.push(String(error?.stack ?? error));
});

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// The lines of the stand-in's log: `start <pid>` and `end <pid>`.
function logLines(folder) {
  try {
    return fs
      .readFileSync(path.join(folder, "stand-in", "log"), "utf8")
      .split("\n")
      .filter((line) => line !== "");
  } catch {
    return [];
  }
}

async function play(scenario) {
  const handlers = {};
  const messages = [];
  const timedOut = [];
  // The stand-in for Pi's `ExtensionAPI`.
  const pi = {
    on(event, handler) {
      (handlers[event] ??= []).push(handler);
      return () => {};
    },
    sendMessage(message, options) {
      messages.push({ message, options });
    },
  };
  const emit = async (event, payload, ctx) => {
    for (const handler of handlers[event] ?? []) {
      await handler(payload, ctx);
    }
  };
  const module = await import(pathToFileURL(scenario.extension).href);
  await module.default(pi);
  let ctx = null;
  for (const step of scenario.steps) {
    if (step.start) {
      const { mode, session, cwd } = step.start;
      ctx = {
        mode,
        hasUI: mode === "tui" || mode === "rpc",
        cwd,
        sessionManager: {
          getSessionId: () => session,
          getCwd: () => cwd,
        },
        isIdle: () => true,
      };
      await emit("session_start", { type: "session_start", reason: "startup" }, ctx);
    } else if (step.shutdown) {
      await emit("session_shutdown", { type: "session_shutdown", reason: "quit" }, ctx);
    } else if (step.write !== undefined) {
      const file = path.join(scenario.folder, step.write);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, step.text);
    } else if (step.delete !== undefined) {
      fs.rmSync(path.join(scenario.folder, step.delete), { force: true });
    } else if (step.wait !== undefined) {
      await sleep(step.wait);
    } else if (step.until !== undefined) {
      const count = () => {
        if (step.until === "messages") {
          return messages.length;
        }
        const word = step.until === "runs" ? "start " : "end ";
        return logLines(scenario.folder).filter((line) => line.startsWith(word)).length;
      };
      const deadline = Date.now() + step.within;
      while (count() < step.count && Date.now() < deadline) {
        await sleep(25);
      }
      if (count() < step.count) {
        timedOut.push(`${step.until} ${step.count}: ${count()}`);
      }
    } else {
      throw new Error(`a step this harness does not know: ${JSON.stringify(step)}`);
    }
  }
  return {
    name: scenario.name,
    handlers: Object.fromEntries(
      Object.entries(handlers).map(([event, list]) => [event, list.length]),
    ),
    messages,
    timedOut,
  };
}

const plan = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const reports = await Promise.all(
  plan.map((scenario) =>
    play(scenario).catch((error) => ({
      name: scenario.name,
      failed: String(error?.stack ?? error),
    })),
  ),
);
// A little time for what would still come, so that it is seen.
await sleep(200);
process.stdout.write(JSON.stringify({ reports, errors }), () => process.exit(0));
