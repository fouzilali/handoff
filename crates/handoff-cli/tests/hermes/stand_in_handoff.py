"""A stand-in for `handoff notify --for hermes`, for tests/hermes_plugin.rs.

It reads its input to its end, waits STAND_IN_SLEEP seconds, appends one line
of JSON to the file STAND_IN_LOG with its arguments, its input, the
HANDOFF_HOME it was given and when it started and ended, and then prints what
STAND_IN_ANSWERS gives for the session id of its input, or for "*", and ends
with that status.
"""

import json
import os
import sys
import time

request = sys.stdin.read()
started = time.time()
time.sleep(float(os.environ.get("STAND_IN_SLEEP", "0")))
try:
    given = json.loads(request)
except ValueError:
    given = request
entry = {
    "argv": sys.argv[1:],
    "input": given,
    "handoff_home": os.environ.get("HANDOFF_HOME"),
    "started": started,
    "ended": time.time(),
}
with open(os.environ["STAND_IN_LOG"], "a", encoding="utf-8") as log:
    log.write(json.dumps(entry) + "\n")
with open(os.environ["STAND_IN_ANSWERS"], encoding="utf-8") as file:
    answers = json.load(file)
session = given.get("session_id") if isinstance(given, dict) else None
answer = answers.get(session, answers.get("*", {"stdout": "", "status": 0}))
sys.stdout.write(answer["stdout"])
sys.stdout.flush()
sys.exit(answer["status"])
