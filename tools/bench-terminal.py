#!/usr/bin/env python3
"""Run in a disposable local terminal. Measures PTY/VT response, not visible frames."""
import fcntl
import json
import os
import re
import select
import statistics
import struct
import sys
import termios
import time
import tty

clock = time.monotonic


def grid():
    return struct.unpack("HHHH", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))


def send(data):
    remaining = memoryview(data)
    while remaining:
        remaining = remaining[os.write(1, remaining):]


def sync():
    send(b"\033[6n")
    deadline = clock() + 5
    reply = bytearray()
    while not reply.endswith(b"R"):
        if not select.select([0], [], [], max(0, deadline - clock()))[0]:
            raise RuntimeError("no terminal DSR reply")
        chunk = os.read(0, 128)
        if not chunk or b"\x03" in chunk:
            raise KeyboardInterrupt
        reply.extend(chunk)
        if len(reply) > 64:
            raise RuntimeError("unexpected input while measuring")
    match = re.fullmatch(rb"\033\[(\d+);(\d+)R", reply)
    if not match:
        raise RuntimeError("expected a cursor position reply, rerun without typing")
    return int(match[1]), int(match[2])


def roundtrips(frame, count, interval=None):
    values = []
    start = clock()
    for i in range(count):
        data = frame(i)
        before = clock()
        send(data)
        sync()
        values.append(1000 * (clock() - before))
        if interval:
            time.sleep(max(0, min(interval, start + (i + 1) * interval - clock())))
        else:
            time.sleep(0.004)
    elapsed = clock() - start
    return {
        "median_ms": round(statistics.median(values), 3),
        "p95_ms": round(sorted(values)[int(0.95 * count)], 3),
        "updates_per_s": round(count / elapsed, 2),
    }


def bulk(line):
    block = line * 512
    blocks = round(8 * 1024 * 1024 / len(block))
    send(b"\033[2J\033[H")
    sync()
    start = clock()
    for _ in range(blocks):
        send(block)
    if sync()[1] != 1:
        raise RuntimeError("unexpected cursor position after bulk write")
    rate = blocks * len(block) / (clock() - start) / (1024 * 1024)
    time.sleep(0.16)
    return round(rate, 2)


def run():
    original = grid()
    if original[0] < 35 or original[1] < 100:
        raise SystemExit("use at least 100 columns and 35 rows")
    send(b"\033[2J\033[H")
    sync()
    time.sleep(0.35)
    lines = {
        "ascii": b"0123456789abcdef" * 5 + b"\r\n",
        "ansi": b"\033[1;36m0123456789\033[0m  \033[32mINFO\033[0m " + b"build output " * 4 + b"\r\n",
        "mixed": ("\033[36m[终端测试]\033[0m " + "简体中文 abcdef  " * 4 + "\r\n").encode(),
    }

    def command(i):
        return f"\r\033[32m> \033[0mcommand {i:03d}    ".encode()

    result = {"rows_cols_pixels": original, "empty": roundtrips(command, 60)}
    result["mib_per_s"] = {name: bulk(line) for name, line in lines.items()}
    result["full"] = roundtrips(command, 60)
    for name in ("ansi", "mixed"):
        def frame(i):
            row = f"{i:08d} ".encode() + lines[name][:-2]
            return b"\033[H" + b"\r\n".join([row] * 35)
        result[name] = roundtrips(frame, 120, 1 / 60)
    if grid() != original:
        raise RuntimeError("terminal size changed, rerun at a fixed size")
    return result


if __name__ == "__main__":
    if not (os.isatty(0) and os.isatty(1)):
        raise SystemExit("run in a disposable local PTY")
    previous = termios.tcgetattr(0)
    try:
        tty.setraw(0)
        summary = run()
    finally:
        termios.tcsetattr(0, termios.TCSANOW, previous)
        send(b"\033[0m\033[2J\033[H")
    print(json.dumps(summary, indent=2))
