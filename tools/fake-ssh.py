#!/usr/bin/env python3
"""Stands in for /usr/bin/ssh in the desktop tunnel test: real port forwards, no login.

The master process does the forwarding, so killing it cuts them, as a real ssh would.
Its pid is written to $HERMES_FAKE_SSH_PID.
"""
import os
import socket
import sys
import threading
import time

args = sys.argv[1:]


def pipe(source, sink):
    try:
        while data := source.recv(65536):
            sink.sendall(data)
    except OSError:
        pass
    for end in (source, sink):
        try:
            end.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def serve(local, remote):
    listener = socket.create_server(("127.0.0.1", local))

    def accept():
        while True:
            client, _ = listener.accept()
            server = socket.create_connection(("127.0.0.1", remote))
            for pair in ((client, server), (server, client)):
                threading.Thread(target=pipe, args=pair, daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()


control = args[args.index("-S") + 1] if "-S" in args else None

if "-M" in args:
    with open(os.environ["HERMES_FAKE_SSH_PID"], "w") as file:
        file.write(str(os.getpid()))
    open(control, "w").close()
    served = set()
    while True:
        folder = os.path.dirname(control)
        for name in os.listdir(folder):
            if name.endswith(".forward") and name not in served:
                served.add(name)
                local, remote = name.removesuffix(".forward").split("-")
                serve(int(local), int(remote))
                open(os.path.join(folder, f"{local}.ready"), "w").close()
        time.sleep(0.05)
elif "-O" in args:
    if args[args.index("-O") + 1] == "forward":
        _, local, _, remote = args[args.index("-L") + 1].split(":")
        folder = os.path.dirname(control)
        open(os.path.join(folder, f"{local}-{remote}.forward"), "w").close()
        while not os.path.exists(os.path.join(folder, f"{local}.ready")):
            time.sleep(0.05)
else:
    # Discovery: a Hermes home with no gateway control socket.
    sys.stdin.read()
    print("home=/tmp/fake-hermes")
