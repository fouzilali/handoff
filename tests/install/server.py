#!/usr/bin/env python3
"""The local server for the tests of install.sh (specification section 9, Install).

    python3 server.py ROOT PORT_FILE LOG_FILE [CERTIFICATE KEY]

It serves the files under ROOT on 127.0.0.1 only, on a port the system
chooses. When it is listening it writes two lines to PORT_FILE: that port,
and a second port on 127.0.0.1 that it holds without listening on it. A
connection to the second port is refused, and no other program can take the
port while the tests run: it stands for a server that is down. Every request
is written to LOG_FILE as one line, `GET <path>`, before it is answered, so a
test can read which files a run of install.sh asked for.

With CERTIFICATE and KEY, two PEM files, it serves the same files over https
as well, on a third port, which is the third line of PORT_FILE.

The first part of a path can ask for a fault:

    /short-binary/<path>   a file named `handoff-...` is announced at its full
                           length, half of it is sent, and the connection is
                           closed: a download that is cut short
    /short-sums/<path>     the same for a file named `SHA256SUMS`
    /redirect/<path>       a redirect to the same file over plain http
    /redirect-https/<path> a redirect to the same file over https
    /silent-sums/<path>    a request for a file named `SHA256SUMS` is read and
                           never answered: the connection stays open, and
                           nothing is sent
    /slow-binary/<path>    a file named `handoff-...` is announced at its full
                           length and then sent one byte each second
    /huge-binary/<path>    a file named `handoff-...` is announced as one byte
                           longer than 256 MiB, the most install.sh takes,
                           and zeros follow it up to that length
    /no-length/<path>      the answer does not say how long the file is

It uses the standard library only and runs until it is killed.
"""

import http.server
import os
import socket
import ssl
import sys
import threading
import time

FAULTS = (
    "short-binary",
    "short-sums",
    "redirect",
    "redirect-https",
    "silent-sums",
    "slow-binary",
    "huge-binary",
    "no-length",
)

# One byte more than install.sh takes for a binary.
HUGE = 256 * 1024 * 1024 + 1

# How long a connection that is sent nothing is kept open, in seconds. The
# other side is expected to give up long before.
HOLD = 600


def main():
    if len(sys.argv) not in (4, 6):
        sys.exit("usage: server.py ROOT PORT_FILE LOG_FILE [CERTIFICATE KEY]")
    root, port_file, log_file = sys.argv[1], sys.argv[2], sys.argv[3]
    log_lock = threading.Lock()
    # The port of each scheme that is served, for the redirects.
    ports = {}

    def log(line):
        with log_lock:
            with open(log_file, "a", encoding="ascii", errors="replace") as out:
                out.write(line + "\n")

    class Handler(http.server.BaseHTTPRequestHandler):
        # HTTP/1.0: one request for each connection, closed after the answer.

        def do_GET(self):
            log("GET " + self.path)
            parts = self.path.lstrip("/").split("/")
            fault = None
            if parts and parts[0] in FAULTS:
                fault = parts.pop(0)
            if not parts or any(part in ("", ".", "..") for part in parts):
                self.send_error(404)
                return
            path = os.path.join(root, *parts)
            if not os.path.isfile(path):
                self.send_error(404)
                return
            if fault in ("redirect", "redirect-https"):
                scheme = "https" if fault == "redirect-https" else "http"
                if scheme not in ports:
                    self.send_error(404)
                    return
                self.send_response(302)
                self.send_header(
                    "Location", "%s://127.0.0.1:%d/%s" % (scheme, ports[scheme], "/".join(parts))
                )
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            with open(path, "rb") as file:
                data = file.read()
            name = parts[-1]
            binary = name.startswith("handoff-")
            if fault == "silent-sums" and name == "SHA256SUMS":
                self.hold()
                return
            cut = (fault == "short-binary" and binary) or (
                fault == "short-sums" and name == "SHA256SUMS"
            )
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            if fault == "huge-binary" and binary:
                self.send_header("Content-Length", str(HUGE))
            elif fault != "no-length":
                self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            # Whatever the fault, the connection ends with this answer.
            self.close_connection = True
            if fault == "slow-binary" and binary:
                try:
                    for at in range(len(data)):
                        self.wfile.write(data[at : at + 1])
                        self.wfile.flush()
                        time.sleep(1)
                except OSError:
                    # The other side gave up, which is what the test waits for.
                    pass
                return
            if fault == "huge-binary" and binary:
                # The file, and then nothing but zeros up to the length that
                # was announced. A curl that is told the limit closes the
                # connection when it reads that length, before any of this.
                try:
                    self.wfile.write(data)
                    left = HUGE - len(data)
                    block = bytes(1024 * 1024)
                    while left > 0:
                        self.wfile.write(block[:left])
                        left -= len(block)
                except OSError:
                    pass
                return
            if cut:
                self.wfile.write(data[: len(data) // 2])
                self.wfile.flush()
                self.close_connection = True
                try:
                    self.connection.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                return
            try:
                self.wfile.write(data)
            except OSError:
                # The other side closed the connection before it had the file.
                pass

        def hold(self):
            """Keeps the connection open and sends nothing, until the other
            side closes it."""
            self.close_connection = True
            self.connection.settimeout(HOLD)
            try:
                while self.connection.recv(4096):
                    pass
            except OSError:
                pass

        def log_message(self, format, *args):
            # The requests are in LOG_FILE. Nothing goes to standard error.
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    ports["http"] = server.server_address[1]
    # Bound and never listened on: the port of a server that is down.
    down = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    down.bind(("127.0.0.1", 0))
    lines = [ports["http"], down.getsockname()[1]]
    if len(sys.argv) == 6:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(sys.argv[4], sys.argv[5])
        secure = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        secure.daemon_threads = True
        secure.socket = context.wrap_socket(secure.socket, server_side=True)
        ports["https"] = secure.server_address[1]
        lines.append(ports["https"])
        threading.Thread(target=secure.serve_forever, daemon=True).start()
    temporary = port_file + ".tmp"
    with open(temporary, "w", encoding="ascii") as out:
        out.write("".join("%d\n" % port for port in lines))
    os.replace(temporary, port_file)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
