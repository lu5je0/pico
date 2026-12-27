"""Run with Python + asyncssh + bcrypt and a JDK 17+. Only connects to its own loopback fixtures."""
import asyncio
import base64
import os
from pathlib import Path
import subprocess
import tempfile

import asyncssh

ROOT = Path(__file__).resolve().parents[1]
LOOPBACK = '127.0.0.1'


class Echo(asyncssh.SSHServerSession):
    def connection_made(self, chan):
        self.channel = chan

    def pty_requested(self, term_type, term_size, term_modes):
        self.banner = f'{term_type} {term_size[0]}x{term_size[1]}\n'
        return True

    def shell_requested(self):
        return True

    def session_started(self):
        self.channel.write(self.banner)

    def terminal_size_changed(self, width, height, _w, _h):
        self.channel.write(f'resize:{width}x{height}\n')

    def data_received(self, data, _datatype):
        self.channel.write('echo:' + data)


class Server(asyncssh.SSHServer):
    def __init__(self, client, target=None):
        self.client = client
        self.target = target

    def public_key_auth_supported(self):
        return True

    def password_auth_supported(self):
        return True

    def validate_public_key(self, username, key):
        return username == 'test' and key.public_data == self.client.public_data

    def validate_password(self, username, password):
        return username == 'test' and password == 'fixture'

    def session_requested(self):
        return Echo() if self.target is None else False

    def connection_requested(self, dest_host, dest_port, _src_host, _src_port):
        return dest_host == LOOPBACK and dest_port == self.target


async def main(out):
    target_key, jump_key, client = [asyncssh.generate_private_key('ssh-ed25519') for _ in range(3)]
    key_file = out / 'id'
    key_file.write_bytes(client.export_private_key('openssh', passphrase='fixture'))
    server = await asyncssh.create_server(lambda: Server(client), LOOPBACK, 0,
                                         server_host_keys=[target_key], line_editor=False, config=None)
    async with server:
        gateway = await asyncssh.create_server(lambda: Server(client, server.get_port()), LOOPBACK, 0,
                                               server_host_keys=[jump_key], config=None)
        async with gateway:
            for mr in ['false', 'true']:
                proc = await asyncio.create_subprocess_exec(
                    'java', '-Djdk.util.jar.enableMultiRelease=' + mr,
                    '-cp', str(out) + os.pathsep + 'libs/*', 'SshTest', str(server.get_port()),
                    str(gateway.get_port()), base64.b64encode(target_key.public_data).decode(),
                    base64.b64encode(jump_key.public_data).decode(), str(key_file), cwd=ROOT)
                if await asyncio.wait_for(proc.wait(), 60):
                    raise SystemExit(1)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(['javac', '--release', '17', '-Xlint:all', '-cp', 'libs/*', '-d', tmp,
                        'java/dev/relay/ssh/Ssh.java', 'tools/SshTest.java'], cwd=ROOT, check=True)
        asyncio.run(main(Path(tmp)))
