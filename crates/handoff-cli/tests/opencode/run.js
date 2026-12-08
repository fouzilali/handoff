// Runs the handoff plugin for OpenCode without OpenCode (specification,
// section 10, Notices, item 7).
//
//   node run.js <handoff.js> <scene.json>
//
// The plugin is the file `handoff init` writes into OpenCode's plugins
// folder, imported as it is. It is given a stand-in for the context
// OpenCode 2 gives a plugin's `setup(ctx)`: `ctx.location.directory`, and
// `ctx.session.list` and `ctx.session.synthetic`, which record what they
// are asked and answer as the scene says. Nothing else of OpenCode is
// there, so a plugin that reached for more would fail here.
//
// The scene's steps change the notices folder as the daemon does, wait for
// what should follow, and end the plugin as OpenCode does when it unloads
// it. What the stand-in was asked is written to standard output as JSON.
// The Rust test that started this reads it, and the log of the stand-in
// for `handoff` that the plugin ran, and decides.
//
// What this proves and what it does not: it proves what the plugin's own
// code does with the context it is given and with the notices folder. It
// does not prove what OpenCode does with a synthetic message, nor that
// OpenCode gives a plugin this context: that is what the documentation and
// the source of OpenCode 2.4.3 say, which the specification quotes.

"use strict"

const { EventEmitter } = require("node:events")
const fs = require("node:fs")
const { syncBuiltinESMExports } = require("node:module")
const path = require("node:path")
const { pathToFileURL } = require("node:url")

const [pluginFile, sceneFile] = process.argv.slice(2)
const scene = JSON.parse(fs.readFileSync(sceneFile, "utf8"))

const asked = { list: [], synthetic: [] }
const waits = []
const errors = []
let sessions = scene.sessions ?? []
let listFails = false
let syntheticFails = false

process.on("unhandledRejection", (reason) => errors.push(`unhandled rejection: ${reason}`))
process.on("uncaughtException", (error) => errors.push(`uncaught exception: ${error}`))

// What OpenCode's server gives a plugin of its methods, as far as the
// plugin uses them. `list` answers the first `limit` of the scene's
// sessions, newest first, as OpenCode's does.
const ctx = {
  location: { directory: scene.directory, project: { id: "prj_test", directory: scene.directory } },
  session: {
    async list(input) {
      asked.list.push(input)
      if (listFails) throw new Error("the stand-in refuses the listing")
      const limit = typeof input?.limit === "number" ? input.limit : 50
      return { data: sessions.slice(0, limit).map((id) => ({ id })), cursor: {} }
    },
    async synthetic(input) {
      asked.synthetic.push(input)
      if (syntheticFails) throw new Error("the stand-in refuses the message")
      return { id: `msg_${asked.synthetic.length}`, type: "synthetic" }
    },
  },
}

// How many times the stand-in for `handoff` was started.
const runs = () =>
  fs.existsSync(scene.log) ? fs.readdirSync(scene.log).filter((name) => name.startsWith("run.")).length : 0

const counted = {
  notify: runs,
  list: () => asked.list.length,
  synthetic: () => asked.synthetic.length,
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

// The watches the plugin has set up and not been told an error of, and how
// many it set up in all.
const watching = []
let watches = 0

// Has every watch the plugin sets up counted and kept, so that a scene can
// break it. With `ms`, every watch also begins `ms` after `watch` returned.
// Node's does on macOS: libuv sets it up on another thread, and a change
// that came before that is never told.
const watchThroughHere = (ms) => {
  const { watch } = fs
  fs.watch = (folder, changed) => {
    watches += 1
    let watcher
    if (ms) {
      watcher = new EventEmitter()
      let real
      const begin = setTimeout(() => {
        real = watch(folder, changed)
        real.on("error", (error) => watcher.emit("error", error))
      }, ms)
      watcher.close = () => {
        clearTimeout(begin)
        real?.close()
      }
    } else {
      watcher = watch(folder, changed)
    }
    watching.push(watcher)
    return watcher
  }
  syncBuiltinESMExports()
}

// Breaks every watch the plugin has: each is told an error, as Node tells a
// watcher whose folder it can no longer watch.
const breakWatches = () => {
  for (const watcher of watching.splice(0)) {
    watcher.emit("error", new Error("the stand-in breaks the watch"))
  }
}

// Writes a notice as the daemon does: a temporary file, then a rename.
const write = (name, text) => {
  const temporary = path.join(scene.notices, `.tmp-${process.pid}-${Date.now()}`)
  fs.writeFileSync(temporary, text ?? "{}\n")
  fs.renameSync(temporary, path.join(scene.notices, name))
}

const main = async () => {
  const plugin = (await import(pathToFileURL(pluginFile).href)).default
  const report = { id: plugin.id, setup: null, server: null }
  let cleanup
  for (const step of scene.steps) {
    if (step.setup) {
      watchThroughHere(step.watch_late)
      const context = step.without_location ? { session: ctx.session } : ctx
      const returned = plugin.setup(context)
      report.setup = typeof returned
      if (typeof returned === "function") cleanup = returned
    } else if (step.server) {
      report.server = JSON.stringify(plugin.server())
    } else if (step.mkdir) {
      fs.mkdirSync(scene.notices, { recursive: true })
    } else if (step.write) {
      write(step.write, step.text)
    } else if (step.break_watch) {
      breakWatches()
    } else if (step.remove) {
      fs.rmSync(path.join(scene.notices, step.remove))
    } else if (step.sessions) {
      sessions = step.sessions
    } else if ("list_fails" in step) {
      listFails = step.list_fails
    } else if ("synthetic_fails" in step) {
      syntheticFails = step.synthetic_fails
    } else if (step.pause) {
      await sleep(step.pause)
    } else if (step.until) {
      // Long enough for a debug build of handoff to start on a busy
      // machine: a wait that is reached ends at once.
      const deadline = Date.now() + (step.within ?? 30_000)
      while (counted[step.until]() < step.count && Date.now() < deadline) await sleep(20)
      waits.push({ until: step.until, count: step.count, reached: counted[step.until]() >= step.count })
    } else if (step.cleanup) {
      if (cleanup) await cleanup()
    } else {
      throw new Error(`a step this harness does not know: ${JSON.stringify(step)}`)
    }
  }
  return { ...report, asked, waits, errors, notify: runs(), watches }
}

main().then(
  (report) => {
    // The process ends only when the report is written out: a report longer
    // than a pipe holds would be cut off by an exit that came at once.
    process.stdout.write(JSON.stringify(report), () => process.exit(0))
  },
  (error) => {
    process.stderr.write(`${error?.stack ?? error}\n`)
    process.exit(1)
  },
)
