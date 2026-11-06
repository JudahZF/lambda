#!/usr/bin/env python3
"""A minimal QMP client for the phase V0 VM: one command per call, JSON in and out.

    qmp.py SOCKET '{"execute": "query-status"}'
    qmp.py SOCKET --keys spc 20     # press a key once a second for 20 seconds
"""

import json
import socket
import sys
import time


def connect(path):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.connect(path)
    stream = sock.makefile("rw")
    json.loads(stream.readline())  # greeting
    stream.write(json.dumps({"execute": "qmp_capabilities"}) + "\n")
    stream.flush()
    reply(stream)
    return sock, stream


def reply(stream):
    while True:
        message = json.loads(stream.readline())
        if "event" not in message:
            return message


def execute(stream, command):
    stream.write(json.dumps(command) + "\n")
    stream.flush()
    return reply(stream)


def main():
    path, rest = sys.argv[1], sys.argv[2:]
    _, stream = connect(path)
    if rest[0] == "--keys":
        key, seconds = rest[1], int(rest[2])
        for _ in range(seconds):
            execute(stream, {"execute": "send-key", "arguments": {"keys": [{"type": "qcode", "data": key}]}})
            time.sleep(1)
        return
    print(json.dumps(execute(stream, json.loads(rest[0])), indent=2))


if __name__ == "__main__":
    main()
