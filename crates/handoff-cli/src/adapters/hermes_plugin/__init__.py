"""handoff for Hermes Agent: tells a session that a handoff.md message waits.

`handoff init` installs this plugin, and `handoff init --remove` takes it out
again (handoff.md's specification, section 10, Notices, item 8).

It looks at the handoff folder's state/notices/ once a second. When the files
there have changed and a notice is there, it runs `handoff notify --for
hermes` once for each session it knows, one run at a time, and puts what that
prints into the session with ctx.inject_message. An idle session starts a turn
with it, and Hermes takes it as the person's own message, so that is only the
line "Handoff: 1 message is waiting. Call handoff_inbox.", or the count for
more: nothing a sender wrote.

Every rule of what is said, and to which session, is in `handoff notify`.
This file adds none, keeps no secret, reads no message and calls no handoff
tool. It uses Python's standard library and Hermes's plugin API alone.

handoff.json, beside this file, says what to run: `command`, the program and
its arguments; `env`, the variables to run it with, which hold HANDOFF_HOME
for a handoff folder that is not the default one; and `notices`, the folder
to look at. `init` writes it.

The sessions it knows are those whose turns it has seen end, and it tells
those where a person sees what the agent does: a session of the TUI or of
the desktop app, and a private chat. It leaves out the classic CLI, which
does not show a turn it did not start, an editor through ACP, a group chat,
whose answer others would read, a chat of the API server or of a webhook, a
cron job, a subagent and a fork.
"""

import json
import logging
import os
import subprocess
import threading

logger = logging.getLogger(__name__)

# How often state/notices/ is looked at, in seconds.
POLL_SECONDS = 1.0

# How long one run of `handoff notify` may take, in seconds.
RUN_SECONDS = 10

# The file beside this one that says what to run.
SETTINGS = "handoff.json"

# The variable of the handoff folder. The plugin's own is never passed on:
# `env` of handoff.json says which folder the command is for.
HOME_VARIABLE = "HANDOFF_HOME"

# The surfaces of a local session that show a person what the agent does.
SHOWN = ("tui", "desktop")

# The surfaces that are no chat of a person: no session; the classic CLI and
# an editor through ACP, and a local session whose client is not known; and
# the API server and webhooks.
NOT_A_CHAT = ("", "cli", "acp", "local", "api_server", "webhook", "msgraph_webhook")


def _settings(folder):
    """What handoff.json says: the command, its variables and the folder of
    the notices. ValueError for one that does not say them."""
    with open(os.path.join(folder, SETTINGS), encoding="utf-8") as file:
        settings = json.load(file)
    if not isinstance(settings, dict):
        raise ValueError("it is not an object")
    command = settings.get("command")
    env = settings.get("env", {})
    notices = settings.get("notices")
    if not (isinstance(command, list) and command and all(isinstance(word, str) for word in command)):
        raise ValueError("command is not a list of words")
    if not (isinstance(env, dict) and all(isinstance(value, str) for value in env.values())):
        raise ValueError("env is not an object of texts")
    if not (isinstance(notices, str) and os.path.isabs(notices)):
        raise ValueError("notices is not an absolute path")
    return command, env, notices


def _session_env(name):
    """A variable of the session the calling hook runs for, as Hermes's
    get_session_env gives it, or ""."""
    try:
        from gateway.session_context import get_session_env
    except ImportError:
        return ""
    try:
        return str(get_session_env(name, "") or "")
    except Exception:  # noqa: BLE001 - Hermes's trouble is not the plugin's to raise.
        return ""


def _ask(ctx, name, default):
    """What ctx.<name>() answers, or `default` where this Hermes has no such
    call or it fails."""
    call = getattr(ctx, name, None)
    if not callable(call):
        return default
    try:
        return call()
    except Exception:  # noqa: BLE001
        return default


class Watcher:
    """The sessions the plugin knows, and the thread that looks at the
    notices and tells them."""

    def __init__(self, ctx, command, env, notices):
        self._ctx = ctx
        self._command = command
        self._env = env
        self._notices = notices
        self._lock = threading.Lock()
        # The key of each session it knows, with its working directory, ""
        # where it has none.
        self._sessions = {}
        # The id of a session with its key, to forget it by its id.
        self._ids = {}
        self._stop = threading.Event()
        self._thread = None

    # ----- the hooks -----

    def seen(self, **kwargs):
        """on_session_start and on_session_end: the session of the calling
        hook is one to tell, or is not."""
        key = _session_env("HERMES_SESSION_KEY") or str(kwargs.get("session_key") or "")
        if not key:
            return
        persons = self._is_persons()
        cwd = str(_ask(self._ctx, "session_cwd", "") or "") if persons else ""
        session_id = str(kwargs.get("session_id") or "")
        with self._lock:
            if persons:
                self._sessions[key] = cwd
                if session_id:
                    self._ids[session_id] = key
            else:
                self._forget(key)

    def gone(self, **kwargs):
        """on_session_finalize: the session is over."""
        key = _session_env("HERMES_SESSION_KEY")
        session_id = str(kwargs.get("session_id") or "")
        with self._lock:
            if not key:
                key = self._ids.get(session_id, "")
            if key:
                self._forget(key)

    def _forget(self, key):
        self._sessions.pop(key, None)
        for session_id in [known for known, of in self._ids.items() if of == key]:
            del self._ids[session_id]

    def _is_persons(self):
        """True when the calling hook runs for a session where a person sees
        what the agent does."""
        if _ask(self._ctx, "in_delegated_child", False) or _ask(self._ctx, "fork_origin", ""):
            return False
        if _session_env("HERMES_CRON_SESSION") == "1":
            return False
        surface = str(_ask(self._ctx, "session_surface", "") or _session_env("HERMES_SESSION_PLATFORM"))
        if surface in SHOWN:
            return True
        if surface in NOT_A_CHAT:
            return False
        return _session_env("HERMES_SESSION_CHAT_TYPE") == "dm"

    # ----- the thread -----

    def start(self):
        # What is there now is no change. A busy machine may run the thread
        # late, and what comes until then is one: so the first look is here.
        last = self._snapshot()
        self._thread = threading.Thread(target=self._run, args=(last,), name="handoff-notices", daemon=True)
        self._thread.start()

    def stop(self):
        self._stop.set()

    def _run(self, last):
        while not self._stop.wait(POLL_SECONDS):
            try:
                now = self._snapshot()
                if now != last:
                    last = now
                    if now:
                        self._tell_all()
            except Exception:  # noqa: BLE001 - the thread goes on.
                logger.warning("handoff: telling the sessions failed", exc_info=True)

    def _snapshot(self):
        """The name, size and time of each notice, or () when the folder
        cannot be read."""
        found = []
        try:
            with os.scandir(self._notices) as entries:
                for entry in entries:
                    if entry.name.endswith(".json") and entry.is_file(follow_symlinks=False):
                        stat = entry.stat(follow_symlinks=False)
                        found.append((entry.name, stat.st_size, stat.st_mtime_ns))
        except OSError:
            return ()
        return tuple(sorted(found))

    def _tell_all(self):
        with self._lock:
            sessions = list(self._sessions.items())
        for key, cwd in sessions:
            if self._stop.is_set():
                return
            text = self._notify(key, cwd)
            if text and not self._inject(key, text):
                # Hermes did not take it: the session is gone.
                with self._lock:
                    self._forget(key)

    def _notify(self, key, cwd):
        """What `handoff notify --for hermes` prints for a session, or ""
        when it fails."""
        request = {"session_id": key}
        if cwd:
            request["cwd"] = cwd
        env = dict(os.environ)
        env.pop(HOME_VARIABLE, None)
        env.update(self._env)
        try:
            done = subprocess.run(
                self._command,
                input=json.dumps(request).encode("utf-8"),
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                env=env,
                timeout=RUN_SECONDS,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return ""
        if done.returncode != 0:
            return ""
        return done.stdout.decode("utf-8", "replace").strip()

    def _inject(self, key, text):
        try:
            return bool(self._ctx.inject_message(text, session_key=key))
        except Exception:  # noqa: BLE001
            return False


def register(ctx):
    """Hermes calls this when it loads the plugin."""
    folder = os.path.dirname(os.path.abspath(__file__))
    try:
        command, env, notices = _settings(folder)
    except (OSError, ValueError) as error:
        logger.warning("handoff: %s cannot be read, so no session is told: %s", SETTINGS, error)
        return
    watcher = Watcher(ctx, command, env, notices)
    ctx.register_hook("on_session_start", watcher.seen)
    ctx.register_hook("on_session_end", watcher.seen)
    ctx.register_hook("on_session_finalize", watcher.gone)
    on_unload = getattr(ctx, "on_unload", None)
    if callable(on_unload):
        on_unload(watcher.stop)
    watcher.start()
