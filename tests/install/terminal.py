#!/usr/bin/env python3
"""Runs a command at a pseudo-terminal, for the tests of install.sh
(specification section 9, Install).

    python3 terminal.py [--no-controlling-terminal] [--when TEXT --send TEXT]
                        [--limit SECONDS] -- COMMAND [ARGUMENT...]

`handoff init` runs only at a terminal, so install.sh looks for one before it
downloads anything. A test run has no terminal. This gives the command one:

- By default the command starts in a session of its own whose controlling
  terminal is a new pseudo-terminal. Its standard input, standard output and
  standard error are that terminal, and `/dev/tty` opens it.
- With `--no-controlling-terminal` the command's standard output and standard
  error are a terminal, its standard input is `/dev/null`, and its session
  has no controlling terminal, so `/dev/tty` cannot be opened.

`--when TEXT --send TEXT` types at the terminal as a person would: once the
command has written the first text, the second is typed. `\\n` and `\\x03`
(Ctrl-C) are understood in the text to send.

Everything the command wrote to the terminal goes to standard output, with
line ends as plain newlines. The exit status is the command's, 128 plus the
signal number when a signal ended it, or 124 when it ran past the limit.

It uses the standard library only.
"""

import argparse
import codecs
import fcntl
import os
import select
import signal
import subprocess
import sys
import termios
import time


def start_with_terminal(command, master, slave):
    """Starts the command in a new session with `slave` as its controlling terminal."""
    pid = os.fork()
    if pid != 0:
        return pid
    try:
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
        for descriptor in (0, 1, 2):
            os.dup2(slave, descriptor)
        os.close(master)
        if slave > 2:
            os.close(slave)
        os.execvp(command[0], command)
    except BaseException as error:  # the child must never return into the test
        try:
            os.write(2, ("terminal.py: could not start the command: %s\n" % error).encode())
        except OSError:
            pass
    os._exit(127)


def main():
    parser = argparse.ArgumentParser(description="Run a command at a pseudo-terminal.")
    parser.add_argument("--no-controlling-terminal", action="store_true")
    parser.add_argument("--when")
    parser.add_argument("--send")
    parser.add_argument("--limit", type=float, default=300.0)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    arguments = parser.parse_args()
    command = arguments.command
    if command and command[0] == "--":
        command = command[1:]
    if not command:
        parser.error("no command")
    if (arguments.when is None) != (arguments.send is None):
        parser.error("--when and --send go together")
    to_send = None
    if arguments.send is not None:
        to_send = codecs.decode(arguments.send, "unicode_escape").encode("latin-1")
    when = arguments.when.encode() if arguments.when is not None else None

    master, slave = os.openpty()
    process = None
    if arguments.no_controlling_terminal:
        process = subprocess.Popen(
            command,
            stdin=subprocess.DEVNULL,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        pid = process.pid
    else:
        pid = start_with_terminal(command, master, slave)

    def read_some():
        """What the command wrote: bytes, b"" when nothing came within a
        moment, or None when the terminal has ended."""
        readable, _, _ = select.select([master], [], [], 0.05)
        if not readable:
            return b""
        try:
            data = os.read(master, 65536)
        except OSError:
            return None
        return data if data else None

    def ended_with():
        """The command's exit status, or None while it runs."""
        if process is not None:
            code = process.poll()
            if code is None:
                return None
            return code if code >= 0 else 128 - code
        ended, raw = os.waitpid(pid, os.WNOHANG)
        if ended != pid:
            return None
        if os.WIFSIGNALED(raw):
            return 128 + os.WTERMSIG(raw)
        return os.WEXITSTATUS(raw)

    # This process keeps `slave` open until the command has ended and
    # everything it wrote has been read. Some systems throw away what was
    # written to a terminal that nothing holds open any more. The terminal
    # ends all the same when the process that controls it exits: macOS then
    # answers every read with nothing.
    written = b""
    status = None
    timed_out = False
    terminal_ended = False
    deadline = time.monotonic() + arguments.limit
    while True:
        data = None if terminal_ended else read_some()
        if data:
            written += data
            if to_send is not None and when in written:
                os.write(master, to_send)
                to_send = None
            continue
        if data is None:
            terminal_ended = True
        status = ended_with()
        if status is not None:
            # The command has ended. Read what it wrote last.
            while not terminal_ended:
                data = read_some()
                if not data:
                    break
                written += data
            break
        if time.monotonic() > deadline:
            timed_out = True
            try:
                os.killpg(pid, signal.SIGKILL)
            except OSError:
                pass
            if process is not None:
                process.wait()
            else:
                os.waitpid(pid, 0)
            status = 124
            break
        if terminal_ended:
            time.sleep(0.02)
    os.close(slave)
    os.close(master)

    sys.stdout.buffer.write(written.replace(b"\r\n", b"\n"))
    if timed_out:
        sys.stdout.buffer.write(b"\nterminal.py: the command ran past the limit and was killed\n")
    sys.stdout.buffer.flush()
    sys.exit(status)


if __name__ == "__main__":
    main()
