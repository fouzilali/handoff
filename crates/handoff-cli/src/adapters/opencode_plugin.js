// handoff: tells an OpenCode session about new handoff messages.
//
// `handoff init` installed this file, and `handoff init --remove` takes it
// out again. It is the push of the handoff.md specification, section 10,
// Notices, item 7. Every rule is in `handoff notify`: this plugin adds none,
// keeps no secret, reads no message and calls no handoff tool.
//
// When the notices in the handoff folder change, it runs
// `handoff notify --for opencode` for the session used last in the folder
// OpenCode has open, and puts what that prints into the session as a
// synthetic message, which an idle session starts a turn with. OpenCode 2
// runs it. OpenCode 1 calls `server()` below, which does nothing.

import { spawn } from "node:child_process"
import { readdirSync, statSync, watch } from "node:fs"

// What `handoff init` filled in: the handoff binary, the variables it
// needs, and the folder of the notices.
const HANDOFF = /*handoff-init*/ null

// How long a change settles before `notify` runs, in milliseconds.
const SETTLE = 250
// How long `notify` may run.
const LIMIT = 10_000
// How often the folder is looked at beside the watch, and how long to wait
// before watching again a folder that could not be.
const AGAIN = 5_000
// The most of what `notify` prints that is kept, in characters.
const MOST = 65_536

// The first `most` characters of `text`. A character outside the basic
// plane is two units in a string here: it is kept whole or left out.
const first = (text, most) => {
  if (text.length <= most) return text
  let units = 0
  let characters = 0
  for (const character of text) {
    if (characters === most) break
    units += character.length
    characters += 1
  }
  return text.slice(0, units)
}

export default {
  id: "handoff",

  setup(ctx) {
    const directory = ctx?.location?.directory
    if (HANDOFF === null || typeof directory !== "string") return
    let stopped = false
    let started = false
    let watcher
    let looking
    let seen
    let settling
    let retrying
    let running = false
    let again = false

    // The output of one run of `notify` for one session, or "" when it
    // printed nothing, failed or did not end in time.
    const notify = (session) =>
      new Promise((resolve) => {
        const env = { ...process.env, ...HANDOFF.environment }
        if (!Object.hasOwn(HANDOFF.environment ?? {}, "HANDOFF_HOME")) {
          delete env.HANDOFF_HOME
        }
        let child
        try {
          child = spawn(HANDOFF.command, ["notify", "--for", "opencode"], {
            env,
            stdio: ["pipe", "pipe", "ignore"],
            windowsHide: true,
          })
        } catch {
          resolve("")
          return
        }
        // Up to MOST characters of the output are kept, and what comes
        // after them is left out: a long output is cut, not dropped. The
        // output is read as text, so a character that lies across two of
        // the pieces it arrives in is whole. Twice MOST units of a string
        // always hold MOST characters, so no more than that is held.
        let output = ""
        const timer = setTimeout(() => child.kill(), LIMIT)
        child.stdout.setEncoding("utf8")
        child.stdout.on("data", (chunk) => {
          if (output.length < 2 * MOST) output += chunk
        })
        child.on("error", () => {
          clearTimeout(timer)
          resolve("")
        })
        child.on("close", (status, signal) => {
          clearTimeout(timer)
          resolve(status === 0 && signal === null ? first(output, MOST).trim() : "")
        })
        child.stdin.on("error", () => {})
        child.stdin.end(JSON.stringify({ session_id: session, cwd: directory }))
      })

    // Tells the session used last in this folder, when `notify` has
    // something to tell it.
    const tell = async () => {
      try {
        const page = await ctx.session.list({
          directory,
          order: "desc",
          parentID: null,
          archived: false,
          limit: 1,
        })
        const session = page?.data?.[0]?.id
        if (typeof session !== "string" || stopped) return
        const text = await notify(session)
        if (text === "" || stopped) return
        await ctx.session.synthetic({ sessionID: session, text, delivery: "queue" })
      } catch {
        // Nothing is put in. The agent learns of the message from
        // handoff_inbox.
      }
    }

    // One run at a time: a change during a run brings one more run after
    // it.
    const run = async () => {
      if (stopped) return
      if (running) {
        again = true
        return
      }
      running = true
      try {
        do {
          again = false
          await tell()
        } while (again && !stopped)
      } finally {
        running = false
      }
    }

    // When the folder last changed, which it does with every notice that
    // comes or goes.
    const stamp = () => {
      try {
        return statSync(HANDOFF.notices).mtimeMs
      } catch {
        return null
      }
    }

    const look = () => {
      const now = stamp()
      if (stopped || now === seen) return
      seen = now
      clearTimeout(settling)
      settling = setTimeout(run, SETTLE)
    }

    // True when the folder holds a notice. Its names are listed, and no
    // file in it is read.
    const holdsNotices = () => {
      try {
        return readdirSync(HANDOFF.notices).some((name) => !name.startsWith("."))
      } catch {
        return false
      }
    }

    // After a time in which the folder could not be watched: a change that
    // came meanwhile came after the plugin started, and no watch told of it.
    // It is told now, when it left a notice there.
    const catchUp = () => {
      const now = stamp()
      if (stopped || now === seen) return
      seen = now
      if (!holdsNotices()) return
      clearTimeout(settling)
      settling = setTimeout(run, SETTLE)
    }

    // The watch tells of a change at once, but not of every one: on macOS it
    // begins a moment after `watch` returns. So the folder is looked at too.
    //
    // A notice that was there before the plugin started is not told here:
    // the agent learns of it from handoff_inbox (section 10, Notices, item
    // 7, "When it runs"). So the first time, the folder is only remembered
    // as it is, and nothing runs.
    const arm = () => {
      if (stopped) return
      const again = started
      started = true
      if (!again) seen = stamp()
      try {
        watcher = watch(HANDOFF.notices, look)
        watcher.on("error", rearm)
        looking = setInterval(look, AGAIN)
        if (again) catchUp()
      } catch {
        rearm()
      }
    }

    const rearm = () => {
      clearInterval(looking)
      clearTimeout(retrying)
      try {
        watcher?.close()
      } catch {}
      watcher = undefined
      if (!stopped) retrying = setTimeout(arm, AGAIN)
    }

    arm()
    return () => {
      stopped = true
      clearInterval(looking)
      clearTimeout(settling)
      clearTimeout(retrying)
      try {
        watcher?.close()
      } catch {}
    }
  },

  // OpenCode 1 runs plugins of another kind, and calls this. The push is
  // for OpenCode 2 alone, so there is nothing to do here.
  server() {
    return {}
  },
}
