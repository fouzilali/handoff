"""Runs handoff's plugin for Hermes Agent against a stand-in of Hermes's
plugin API, for tests/hermes_plugin.rs (handoff.md's specification, section
10, Notices, item 8).

Usage: python3 -I -B run.py <plugin folder> <scenario.json>

The plugin is loaded as Hermes loads a user plugin
(hermes_cli/plugins_loader.py: importlib.util.spec_from_file_location with
submodule_search_locations, then exec_module and register(ctx)), unchanged.
What stands in for Hermes:

- gateway.session_context.get_session_env, which answers for the session
  the calling hook runs for, as Hermes binds HERMES_SESSION_* to a turn;
- a ctx with register_hook, inject_message, session_cwd, session_surface,
  in_delegated_child, fork_origin and on_unload, which records what the
  plugin does.

A scenario is a list of steps, played in order:

- {"turn": <session>}: Hermes ends a turn of the session: on_session_end.
- {"start": <session>}: the first turn of a session: on_session_start.
- {"finalize": <session>, "bound": true|false}: on_session_finalize, with
  the session's variables bound or not.
- {"notice": <file name>, "content": <text>}: a notice is written to the
  folder of the notices, atomically, as the daemon writes one.
- {"clear": <file name>}: a notice goes.
- {"refuse": true|false}: whether Hermes takes what is injected.
- {"wait_injected": <count>}: waits until that many messages were
  injected, for at most 20 seconds.
- {"wait_runs": <count>, "log": <path>}: waits until the stand-in command
  logged that many runs.
- {"settle": <seconds>}: waits, to show that nothing more happens.
- {"unload": true}: Hermes unloads the plugin: the on_unload callbacks.

A session is {"key", "id", "surface", "chat_type", "cwd", "cron",
"delegated", "fork"}, each optional.

Beside "steps", a scenario may hold "late_thread": the seconds until a
thread the plugin starts really runs, as on a busy machine.

It prints one JSON object: the hooks the plugin registered, every message
it injected, whether its thread is alive at the end, and what it logged.
"""

import contextvars
import importlib.util
import json
import logging
import os
import sys
import threading
import time
import types

SESSION = contextvars.ContextVar("session", default=None)


def get_session_env(name, default=""):
    """Hermes's get_session_env: the bound session's variable, and outside
    a session the process's own."""
    session = SESSION.get()
    if session is None:
        return os.environ.get(name, default)
    return session_variables(session).get(name, default)


def session_variables(session):
    variables = {}
    if session.get("key"):
        variables["HERMES_SESSION_KEY"] = session["key"]
    if session.get("id"):
        variables["HERMES_SESSION_ID"] = session["id"]
    surface = session.get("surface", "")
    if surface not in ("cli", "tui", "desktop", "acp", ""):
        variables["HERMES_SESSION_PLATFORM"] = surface
    variables["HERMES_SESSION_CHAT_TYPE"] = session.get("chat_type", "dm")
    if session.get("cron"):
        variables["HERMES_CRON_SESSION"] = "1"
    return variables


gateway = types.ModuleType("gateway")
gateway.__path__ = []
session_context = types.ModuleType("gateway.session_context")
session_context.get_session_env = get_session_env
sys.modules["gateway"] = gateway
sys.modules["gateway.session_context"] = session_context


class Ctx:
    """A stand-in for Hermes's PluginContext."""

    def __init__(self):
        self.hooks = {}
        self.injected = []
        self.unloads = []
        self.accept = True
        self.lock = threading.Lock()

    def register_hook(self, name, callback):
        self.hooks.setdefault(name, []).append(callback)

    def inject_message(self, content, role="user", *, session_key=None, origin=None):
        with self.lock:
            # Read before the message is seen: a step may change it then.
            accept = self.accept
            self.injected.append(
                {
                    "content": content,
                    "role": role,
                    "session_key": session_key,
                    "origin": origin,
                    "bound": SESSION.get() is not None,
                }
            )
            return accept

    def session_cwd(self):
        session = SESSION.get()
        return "" if session is None else session.get("cwd", "")

    def session_surface(self):
        session = SESSION.get()
        if session is None:
            return ""
        return session.get("surface", "")

    def in_delegated_child(self, *, include_subprocesses=False):
        session = SESSION.get()
        return bool(session and session.get("delegated"))

    def fork_origin(self):
        session = SESSION.get()
        return "" if session is None else session.get("fork", "")

    def on_unload(self, callback):
        self.unloads.append(callback)


def load(folder):
    spec = importlib.util.spec_from_file_location(
        "hermes_plugins.handoff",
        os.path.join(folder, "__init__.py"),
        submodule_search_locations=[folder],
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules["hermes_plugins.handoff"] = module
    spec.loader.exec_module(module)
    return module


def fire(ctx, hook, session, bound=True, **payload):
    token = SESSION.set(session if bound else None)
    try:
        for callback in ctx.hooks.get(hook, []):
            callback(**payload)
    finally:
        SESSION.reset(token)


def wait_for(condition, what):
    deadline = time.monotonic() + 20
    while not condition():
        if time.monotonic() > deadline:
            raise SystemExit("timed out waiting for " + what)
        time.sleep(0.01)


def runs_in(log):
    try:
        with open(log, encoding="utf-8") as file:
            return sum(1 for line in file if line.strip())
    except FileNotFoundError:
        return 0


def register(module, ctx, late):
    """Calls the plugin's register(ctx), with its threads `late` seconds
    late."""
    thread = threading.Thread

    class LateThread(thread):
        def run(self):
            time.sleep(late)
            super().run()

    threading.Thread = LateThread
    try:
        module.register(ctx)
    finally:
        threading.Thread = thread


class Records(logging.Handler):
    def __init__(self):
        super().__init__()
        self.records = []

    def emit(self, record):
        self.records.append(record.levelname + ": " + record.getMessage())


def main():
    folder, scenario_path = sys.argv[1], sys.argv[2]
    with open(scenario_path, encoding="utf-8") as file:
        scenario = json.load(file)
    records = Records()
    logging.getLogger().addHandler(records)
    logging.getLogger().setLevel(logging.INFO)

    module = load(folder)
    module.POLL_SECONDS = scenario.get("poll", 0.05)
    ctx = Ctx()
    register(module, ctx, scenario.get("late_thread", 0))
    # Where the steps write notices: what handoff.json names, when it can
    # be read.
    notices = None
    try:
        with open(os.path.join(folder, "handoff.json"), encoding="utf-8") as file:
            notices = json.load(file).get("notices")
    except (OSError, ValueError, AttributeError):
        pass

    for step in scenario["steps"]:
        if "turn" in step:
            session = step["turn"]
            fire(ctx, "on_session_end", session, session_id=session.get("id", ""),
                 completed=True, interrupted=False, model="model", platform=session.get("surface", ""))
        elif "start" in step:
            session = step["start"]
            fire(ctx, "on_session_start", session, session_id=session.get("id", ""),
                 model="model", platform=session.get("surface", ""))
        elif "finalize" in step:
            session = step["finalize"]
            fire(ctx, "on_session_finalize", session, bound=step.get("bound", True),
                 session_id=session.get("id", ""), platform=session.get("surface", ""))
        elif "notice" in step:
            path = os.path.join(notices, step["notice"])
            temporary = path + ".tmp"
            with open(temporary, "w", encoding="utf-8") as file:
                file.write(step.get("content", "{}"))
            os.replace(temporary, path)
        elif "clear" in step:
            os.remove(os.path.join(notices, step["clear"]))
        elif "refuse" in step:
            ctx.accept = not step["refuse"]
        elif "wait_injected" in step:
            count = step["wait_injected"]
            wait_for(lambda: len(ctx.injected) >= count, "%d injected messages" % count)
        elif "wait_runs" in step:
            count = step["wait_runs"]
            wait_for(lambda: runs_in(step["log"]) >= count, "%d runs" % count)
        elif "settle" in step:
            time.sleep(step["settle"])
        elif "unload" in step:
            for callback in ctx.unloads:
                callback()
            time.sleep(0.3)
        else:
            raise SystemExit("unknown step: %r" % step)

    alive = any(thread.name == "handoff-notices" and thread.is_alive() for thread in threading.enumerate())
    print(json.dumps({
        "hooks": sorted(ctx.hooks),
        "injected": ctx.injected,
        "thread_alive": alive,
        "logged": records.records,
    }))
    # The plugin's thread is a daemon thread: the process ends with this.
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
