#!/usr/bin/env python3
"""Measure PTY echo with/without the Linux relay. No interaction with live sessions."""
import argparse
from contextlib import contextmanager, ExitStack
import json
import os
import select
import shlex
import subprocess
import termios
import time

# Run in an isolated directory with a synthetic shell, including over ssh -tt.
WORKER = r'''
import os, pathlib, subprocess, sys, tempfile, time, tty, threading, termios
tty.setraw(0)
mode, binary, busy, line_hex = sys.argv[1:]
with tempfile.TemporaryDirectory(prefix="pico-bench-") as tmp:
    shell = pathlib.Path(tmp) / "echo"
    shell.write_text("#!" + sys.executable + "\n" + """
import os, tty
tty.setraw(0)
chunk = %r * 128
os.write(1, b'READY')
while True:
    c = os.read(0, 1)
    if not c or c == b'q':
        break
    if c == b'b':
        for _ in range(384):
            data = memoryview(chunk)
            while data:
                data = data[os.write(1,data):]
    os.write(1, c)
""" % bytes.fromhex(line_hex))
    shell.chmod(0o700)
    env = dict(HOME=tmp, XDG_RUNTIME_DIR=tmp, PATH=os.environ['PATH'], SHELL=str(shell))
    if mode == 'direct':
        subprocess.run([shell], env=env, check=True)
    else:
        binary = os.path.abspath(os.path.expanduser(binary))
        with subprocess.Popen([binary, 'serve'], env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL) as server:
            try:
                for i in range(200):
                    if (pathlib.Path(tmp)/'relay-ssh/server.sock').exists():
                        break
                    time.sleep(.01)
                # Continuously consume a second session on this same private server.
                if busy == '1':
                    master, slave = os.openpty()
                    termios.tcsetwinsize(slave, (24,80))
                    other = subprocess.Popen([binary,'attach','2'*32], env=env,
                                             stdin=slave, stdout=slave)
                    ready = b''
                    while len(ready) < 5:
                        if other.poll() is not None:
                            raise RuntimeError('bulk session exited')
                        ready += os.read(master,5-len(ready))
                    if ready != b'READY':
                        raise RuntimeError('unexpected bulk banner')
                    def flood():
                        while True:
                            os.write(master,b'b')
                            block = b''
                            while not block.endswith(b'b'):
                                block = os.read(master,65536)
                                if not block:
                                    return
                    threading.Thread(target=flood,daemon=True).start()
                subprocess.run([binary, 'attach', '1'*32],env=env,check=True)
            finally:
                server.terminate()
                if busy == '1' and 'other' in locals():
                    other.wait(timeout=3)
'''

def read(fd, count):
    data = bytearray()
    while len(data) < count:
        if not select.select([fd], [], [], 8)[0]:
            raise TimeoutError('no echo')
        block = os.read(fd, count-len(data))
        if not block:
            raise EOFError('echo closed')
        data.extend(block)
    return data


@contextmanager
def endpoint(args, mode, line):
    command = ['python3', '-c', WORKER, mode, args.binary, str(int(args.busy)), line.hex()]
    if args.ssh:
        command = ['ssh', '-tt', '-e', 'none', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes',
                   '-oClearAllForwardings=yes', '-oForwardAgent=no', '-oConnectTimeout=6',
                   '-oObscureKeystrokeTiming=no', '--', args.ssh, shlex.join(command)]
    with ExitStack() as stack:
        if args.ssh:
            proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            rx, tx = proc.stdout.fileno(), proc.stdin.fileno()
        else:
            rx, slave = os.openpty()
            tx = rx
            stack.callback(os.close, rx)
            stack.callback(os.close, slave)
            termios.tcsetwinsize(slave, (24,80))
            proc = subprocess.Popen(command, stdin=slave, stdout=slave)
        stack.enter_context(proc)
        try:
            if read(rx, 5) != b'READY':
                raise RuntimeError('unexpected banner')
            yield rx, tx
            os.write(tx,b'q')
            proc.wait(timeout=4)
        finally:
            if proc.poll() is None:
                proc.terminate()


def echo(pair):
    rx, tx = pair
    start = time.perf_counter_ns()
    os.write(tx, b'x')
    if read(rx, 1) != b'x':
        raise RuntimeError('unexpected echo')
    return (time.perf_counter_ns() - start) / 1000


def bench(args):
    text = b'\x1b[36mINFO\x1b[0m '.ljust(80, b'a') if args.color else b'0123456789abcdef'*5
    line = text + b'\r\n'
    with endpoint(args, 'direct', line) as plain, endpoint(args, 'relay', line) as relay:
        stats = {'direct': [], 'relay': []}
        pairs = [('direct', plain), ('relay', relay)]
        for i in range(50 + args.count):
            for name, pair in pairs:
                us = echo(pair)
                if i >= 50:
                    stats[name].append(us)
            pairs.reverse()
        result = {}
        for name, pair in pairs:
            values = sorted(stats[name])
            result[name] = {f'p{p}_us': values[(len(values)-1)*p//100] for p in (50,95,99)}
            start = time.perf_counter()
            os.write(pair[1], b'b')
            n = len(line)*128*384
            data = read(pair[0], n+1)
            elapsed = time.perf_counter()-start
            if data != line*(128*384)+b'b':
                raise RuntimeError('corrupt bulk transfer')
            result[name]['MiB_s'] = round(n/1048576/elapsed, 2)
        print(json.dumps(result))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--ssh',help='optional SSH destination with Python 3 and an installed helper')
    parser.add_argument('--binary', default='~/.local/bin/pico-server')
    parser.add_argument('--count', type=int, default=1000)
    parser.add_argument('--busy',action='store_true',help='run a second bulk output session on the same relay')
    parser.add_argument('--color',action='store_true',help='use 80-byte log lines with ANSI colours')
    args = parser.parse_args()
    if args.count < 1:
        parser.error('--count must be positive')
    bench(args)
