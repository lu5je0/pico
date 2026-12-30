"""Loopback SSH fixtures. Requires asyncssh, bcrypt, JDK 17+ and org.json."""
import asyncio
import base64
import os
from pathlib import Path
import subprocess
import tempfile

import asyncssh
from ssh_test_classpath import ssh_classpath

ROOT = Path(__file__).resolve().parents[1] / 'android'
LOOPBACK = '127.0.0.1'
SID = '0123456789abcdef' * 2
RELAY = 'exec "$HOME/.local/bin/pico-server" '


class Echo(asyncssh.SSHServerSession):
    def __init__(self, role, events):
        self.role = role
        self.events = events
        self.command = None
        self.banner = None
        self.probe = ''

    def connection_made(self, chan):
        self.channel = chan

    def pty_requested(self, term_type, term_size, term_modes):
        self.banner = f'{term_type} {term_size[0]}x{term_size[1]}\n'
        return True

    def shell_requested(self):
        self.events.append((self.role, 'shell'))
        return self.role == 'target'

    def subsystem_requested(self, subsystem):
        self.events.append((self.role, subsystem))
        return self.role == 'target' and subsystem == 'sftp' and self.banner is None

    def exec_requested(self, command):
        # No shell or actual relay is run. Non-PTY channels return synthetic
        # probe results; the two PTY commands use the same echo/resize fixture.
        self.events.append((self.role, command))
        self.command = command
        if self.role != 'gateway':
            return command == 'sh -s' and self.banner is None
        if self.banner is not None:
            return command.startswith((RELAY + 'jump ', RELAY + 'resume '))
        return command in ('uname -sm', 'sh -s', RELAY + 'end ' + SID, RELAY + 'sftp ' + SID)

    def session_started(self):
        if self.banner is not None:
            self.channel.write(self.banner)
        elif self.command == 'uname -sm':
            self.channel.write('Linux x86_64\n')
            self.channel.exit(0)
        elif self.command == RELAY + 'end ' + SID:
            self.channel.exit(0)

    def terminal_size_changed(self, width, height, _w, _h):
        self.channel.write(f'resize:{width}x{height}\n')

    def data_received(self, data, _datatype):
        if self.command == 'sh -s':
            self.probe += data
        elif data == 'eof-then-exit':
            self.channel.write_eof()
            asyncio.get_running_loop().call_later(0.05, self.channel.exit, 0)
        elif data == 'drop-transport':
            self.channel.get_connection().abort()
        elif data in ('exit-0', 'exit-3', 'exit-4', 'exit-7'):
            self.channel.exit(int(data[-1]))
        else:
            self.channel.write('echo:' + data)

    def eof_received(self):
        if self.command != 'sh -s':
            return False
        if self.role == 'target':
            response = 'xterm-pico' if self.probe == 'term-ok\n' else None
        else:
            response = {'probe-ready\n': 'RELAY_READY', 'probe-missing\n': 'RELAY_INSTALL'}.get(self.probe)
        if response:
            self.channel.write(response + '\n')
        self.channel.exit(0 if response else 1)
        return True


class Server(asyncssh.SSHServer):
    def __init__(self, client, events, target=None):
        self.client = client
        self.target = target
        self.role = 'gateway' if target is not None else 'target'
        self.events = events

    def connection_made(self, conn):
        self.events.append((self.role, 'connect'))

    def public_key_auth_supported(self):
        return True

    def password_auth_supported(self):
        return True

    def validate_public_key(self, username, key):
        return username == 'test' and key.public_data == self.client.public_data

    def validate_password(self, username, password):
        return username == 'test' and password == 'fixture'

    def session_requested(self):
        return Echo(self.role, self.events)

    def connection_requested(self, dest_host, dest_port, _src_host, _src_port):
        self.events.append((self.role, 'direct-tcpip', dest_host, dest_port))
        return dest_host == LOOPBACK and dest_port == self.target


def verify_routes(events, port):
    # Check every connection, including rejected attempts. An inner login or
    # install on the target during a persistent jump must fail this check.
    probe = [('gateway', 'connect'), ('gateway', 'uname -sm'), ('gateway', 'sh -s')]
    ordinary = [('gateway', 'direct-tcpip', LOOPBACK, port),
                ('target', 'connect'), ('target', 'sh -s'), ('target', 'shell'), ('target', 'sftp')]
    expected = (probe + ordinary
                + probe + [('gateway', RELAY + f'jump {SID} {LOOPBACK} {port} test'), ('gateway', RELAY + 'sftp ' + SID)]
                + probe + [('gateway', RELAY + 'resume ' + SID), ('gateway', RELAY + 'sftp ' + SID), ('gateway', RELAY + 'end ' + SID)]
                + probe * 6)  # unavailable resume, cancelled login, four invalid endpoints
    if events != expected:
        raise AssertionError(f'unexpected SSH route: {events!r}')


async def main(out, classpath):
    target_key, jump_key, client = [asyncssh.generate_private_key('ssh-ed25519') for _ in range(3)]
    key_file = out / 'id'
    key_file.write_bytes(client.export_private_key('openssh', passphrase='fixture'))
    events = []
    server = await asyncssh.create_server(lambda: Server(client, events), LOOPBACK, 0,
                                         server_host_keys=[target_key], line_editor=False, config=None)
    async with server:
        gateway = await asyncssh.create_server(lambda: Server(client, events, server.get_port()), LOOPBACK, 0,
                                               server_host_keys=[jump_key], line_editor=False, config=None)
        async with gateway:
            for mr in ['false', 'true']:
                for mode in ('basic', 'relay'):
                    events.clear()
                    proc = await asyncio.create_subprocess_exec(
                        'java', '-Djdk.util.jar.enableMultiRelease=' + mr,
                        '-cp', str(out) + os.pathsep + classpath, 'io.pico.android.SshTest', str(server.get_port()),
                        str(gateway.get_port()), base64.b64encode(target_key.public_data).decode(),
                        base64.b64encode(jump_key.public_data).decode(), str(key_file), mode, cwd=ROOT)
                    if await asyncio.wait_for(proc.wait(), 60):
                        raise SystemExit(1)
                    if mode == 'relay':
                        verify_routes(events, server.get_port())
                        print('Gateway-only relay route OK, multi-release=' + mr, flush=True)


if __name__ == '__main__':
    classpath = ssh_classpath()
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(['javac', '--release', '17', '-Xlint:all', '-cp', classpath, '-d', tmp,
                        'src/main/java/io/pico/android/Ssh.java', 'src/main/java/io/pico/android/RelaySessions.java',
                        'src/main/java/io/pico/android/RelayViewport.java',
                        'tests/SshTest.java'], cwd=ROOT, check=True)
        asyncio.run(main(Path(tmp), classpath))
