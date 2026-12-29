"""JDK 17 + cached org.json + asyncssh, on an isolated IPv4 loopback listener."""
import asyncio
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile

import asyncssh
from ssh_test_classpath import ssh_classpath

ROOT = Path(__file__).resolve().parents[1] / 'android'
BIN = 'exec "$HOME/.local/bin/pico-server" '
ID = 'a' * 32
JUMP = ID + ' box.local 2222 dev'
LIST = 'PICO_ORIGINS=1 ' + BIN + 'list --json'
PREPARE = BIN + 'prepare-jump ' + JUMP
OPEN = BIN + 'jump ' + JUMP
VIEW = 'PAWSSH_VIEWPORT=1 PICO_GROUP_RESIZE=1 '
CREATE = VIEW + 'PICO_ORIGIN=' + "小米 ' $1".encode().hex() + ' '


def listing():
    def entry(sid, clients, host, port, user, ts):
        return dict(id=sid, clients=clients, host=host, user=user, port=port,
                    rows=24, cols=80, pid=101, last_activity=ts)
    rows = [entry('b'*32, 0, '', 0, '', 1)]
    rows += [entry(f'{i:032x}', 1, 'h'*200, 22, 'u'*200, 2) for i in range(22)]
    rows += [entry(ID, 2, 'BOX.local', 2222, 'dev', 3)]
    rows[-1]['origin_hex'] = '测试手机'.encode().hex()
    return json.dumps(dict(version=1, sessions=rows)).encode()


class Channel(asyncssh.SSHServerSession):
    def __init__(self, events):
        self.events, self.pty, self.data = events, False, b''

    def connection_made(self, chan):
        self.chan = chan

    def pty_requested(self, *unused):
        self.pty = True
        return True

    def shell_requested(self):
        self.events.append('unexpected shell')
        return False

    def exec_requested(self, cmd):
        self.cmd = cmd
        self.events.append((cmd, self.pty))
        return True

    def session_started(self):
        if self.pty:
            if self.cmd.startswith(VIEW):
                self.chan.write(b'\033]777;PawSSH;si')
                self.chan.write(b'ze;144;51;0\007' + '你'.encode())
                self.chan.write(b'\033]777;PawSSH;size;80;24;1\007')
            self.chan.write(b'OK')
            self.chan.exit(0)
        elif self.cmd == LIST:
            self.chan.write(listing())
            self.chan.exit(0)

    def data_received(self, data, datatype):
        self.data += data

    def eof_received(self):
        if self.cmd != PREPARE:
            return False
        self.events.append(self.data == "临时 mock $'42".encode())
        self.chan.exit(1 if self.events.count(True) == 2 else 0)
        return True


class Server(asyncssh.SSHServer):
    def __init__(self, events):
        self.events = events

    def password_auth_supported(self):
        return True

    def validate_password(self, username, password):
        self.events.append('auth')
        return username == 'fixture' and password == 'test'

    def session_requested(self):
        return Channel(self.events)

    def connection_requested(self, *unused):
        self.events.append('unexpected forwarding')
        return False


async def run(out, cp):
    key = asyncssh.generate_private_key('ssh-ed25519')
    events = []
    async with await asyncssh.create_server(lambda: Server(events), '127.0.0.1', 0,
            config=None, encoding=None, line_editor=False, server_host_keys=[key]) as listener:
        proc = await asyncio.create_subprocess_exec(
            'java', f'-Djava.library.path={ROOT}/build/host', '-cp', out + os.pathsep + cp, 'io.pico.android.RecoveryTest',
            str(listener.get_port()), base64.b64encode(key.public_data).decode(), cwd=ROOT)
        if await asyncio.wait_for(proc.wait(), 60):
            raise SystemExit(1)
    expected = ['auth', (LIST, False)] + ['auth', (PREPARE, False), True, (OPEN, True)] * 2
    expected += ['auth', (OPEN, True), 'auth', (LIST, False), (BIN + 'resume ' + ID, True),
                 'auth', (BIN + 'attach ' + ID, True), 'auth', 'auth']
    expected += ['auth', (LIST, False), (VIEW + BIN + 'resume ' + ID, True),
                 'auth', (CREATE + BIN + 'attach ' + ID, True),
                 'auth', (PREPARE, False), True, (CREATE + OPEN, True)]
    if events != expected:
        raise AssertionError('Unexpected route, PTY, authentication or secret delivery')
    print('Recovery OK: viewport protocol and scaling, automatic password via non-PTY stdin only on a new jump, never on '
          'discovery, resume, direct SSH, ordinary forwarding or a rejected host key')


if __name__ == '__main__':
    cp = ssh_classpath()
    subprocess.run(['bash', ROOT.parent / 'tools/build-core.sh', '--host'], check=True)
    with tempfile.TemporaryDirectory() as work:
        subprocess.run(['javac', '--release', '17', '-encoding', 'UTF-8', '-cp', cp, '-d', work,
                        'src/main/java/io/pico/android/Ssh.java', 'src/main/java/io/pico/android/RelaySessions.java',
                        'src/main/java/io/pico/android/RelayViewport.java', 'src/main/java/io/pico/android/PaneTree.java',
                        'src/main/java/io/pico/android/Reconnect.java',
                        'tests/RecoveryTest.java'], cwd=ROOT, check=True)
        asyncio.run(run(work, cp))
