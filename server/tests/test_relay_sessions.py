"""Run the native pico helper in a private temporary runtime and real PTYs."""
import asyncio
import base64
import fcntl
import importlib.util
import secrets
import shutil
import threading
import json
import os
from pathlib import Path
import platform
import re
import select
import signal
import socket
import stat
import struct
import subprocess
import tempfile
import termios
import time
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[1]
SERVER = ROOT/'assets/relay'/('pico-server-' + platform.machine())
SESSION = '0123456789abcdef' * 2


def wait_for(predicate, timeout=4):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if predicate():
            return
        time.sleep(.03)
    raise AssertionError('timed out waiting for server state')


class Terminal:
    def __init__(self, env, session=SESSION, geometry=(24, 80, 960, 480), op='attach', args=()):
        self.master, self.slave = os.openpty()
        self.set_size(geometry)
        self.cooked = termios.tcgetattr(self.slave)
        self.p = subprocess.Popen([SERVER, op, session, *args], stdin=self.slave,
                                  stdout=self.slave, stderr=self.slave, env=env,
                                  start_new_session=True)

    def set_size(self, geometry):
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack('HHHH', *geometry))
        if hasattr(self, 'p'):
            self.p.send_signal(signal.SIGWINCH)

    def until(self, marker, timeout=4):
        data = bytearray()
        end = time.monotonic() + timeout
        while marker not in data and time.monotonic() < end:
            if select.select([self.master], [], [], .1)[0]:
                chunk = os.read(self.master, 65536)
                if not chunk:
                    break
                data.extend(chunk)
            elif self.p.poll() is not None:
                break
        if marker not in data:
            raise AssertionError(f'missing marker {marker!r}, {len(data)} bytes, exit {self.p.poll()}')
        return bytes(data)

    def send(self, command):
        os.write(self.master, command + b'\r')

    def detach(self, abrupt=False):
        if self.p.poll() is None:
            self.p.send_signal(signal.SIGKILL if abrupt else signal.SIGHUP)
        self.p.wait(timeout=3)
        if not abrupt:
            assert self.cooked == termios.tcgetattr(self.slave)
        os.close(self.slave)
        os.close(self.master)
        return self.p.returncode


class RelayTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='relay-session-')
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.sock = self.base/'relay-ssh/server.sock'
        (self.base/'location').mkdir()
        shell = self.base/'shell'
        shell.write_text('#!/bin/sh\nexport PS1="READY> "\nexec /bin/sh -i\n')
        shell.chmod(0o700)
        # Bash may otherwise send a new bracketed-paste control sequence
        # on a live prompt redraw, after the filtered history is delivered.
        (self.base/'.inputrc').write_text('set enable-bracketed-paste off\n')
        # No host init scripts, agent forwarding or desktop environment in the test shell.
        self.env = dict(HOME=str(self.base), SHELL=str(shell), XDG_RUNTIME_DIR=str(self.base),
                        PATH=os.environ['PATH'], LANG='C.UTF-8')

    def command(self, *args):
        return subprocess.run([SERVER, *args], env=self.env, capture_output=True, timeout=3)

    def start(self):
        self.p = subprocess.Popen([SERVER,'serve'], env=self.env,
                                  stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        self.addCleanup(self.stop)
        def live():
            self.assertIsNone(self.p.poll(), 'serve failed')
            return self.command('status').returncode == 0
        wait_for(live)

    def stop(self):
        if self.p.poll() is None:
            self.p.terminate()
        self.p.wait(timeout=4)

    def test_host_isolation(self):
        self.assertEqual(self.command('version').stdout, b'pico-server 1.3.14\n')
        help_text=self.command('--help')
        self.assertEqual(help_text.returncode,0)
        for token in (b'list',b'--json',b'stop --all',b'resume',b'jump ID HOST PORT USER'):
            self.assertIn(token,help_text.stdout)
        self.assertNotEqual(self.command('status').returncode, 0)
        for sid in ('', 'a'*31, 'f'*33, 'A'*32, '../server', 'f'*30+';s'):
            self.assertEqual(self.command('end',sid).returncode, 64)
            self.assertEqual(self.command('resume',sid).returncode, 64)
        self.sock.parent.mkdir(mode=0o755)
        self.assertNotEqual(self.command('serve').returncode, 0)
        self.sock.parent.rmdir()
        self.sock.parent.symlink_to(self.base/'location')
        self.assertNotEqual(self.command('serve').returncode, 0)
        self.sock.parent.unlink()
        self.start()
        self.assertEqual(stat.S_IMODE(self.sock.parent.stat().st_mode),0o700)
        self.assertEqual(stat.S_IMODE(self.sock.stat().st_mode),0o600)
        self.assertEqual(self.command('frames-status').returncode,0)
        self.assertEqual(self.command('utf8-status').returncode,0)
        self.assertTrue(stat.S_ISSOCK(self.sock.stat().st_mode))
        self.assertNotEqual(self.command('serve').returncode, 0)
        with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as idle:
            idle.connect(str(self.sock))
            self.assertEqual(self.command('status').returncode,0)
            with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as bad:
                bad.settimeout(1)
                bad.connect(str(self.sock))
                bad.sendall(b'A' + b'a'*64000)
                self.assertEqual(bad.recv(1),b'')
        self.assertEqual(self.command('end',SESSION).returncode,0)
        self.stop()
        self.assertFalse(self.sock.exists())

    def sessions(self, command='list'):
        result=self.command(command)
        self.assertEqual(result.returncode,0,result.stderr)
        header,*lines=result.stdout.decode('ascii').splitlines()
        self.assertEqual(header.split(),['ID','PID','STATE','ROWS','COLS'])
        rows={}
        for line in lines:
            sid,pid,state,height,width=line.split()
            self.assertRegex(sid,r'^[0-9a-f]{8,32}$')
            self.assertNotIn(sid,rows)
            self.assertIn(state,('attached','detached'))
            rows[sid]=(int(pid),state,int(height),int(width))
        return rows

    def metadata(self, command='list'):
        result=self.command(command,'--json')
        self.assertEqual(result.returncode,0,result.stderr)
        self.assertLess(len(result.stdout),65536)
        data=json.loads(result.stdout)
        self.assertEqual(set(data),{'version','sessions'})
        self.assertEqual(data['version'],1)
        sessions={}
        for item in data['sessions']:
            self.assertEqual(set(item),{'id','pid','clients','rows','cols','host','user','port','last_activity'})
            self.assertRegex(item['id'],r'^[0-9a-f]{32}$')
            self.assertNotIn(item['id'],sessions)
            self.assertIn(item['clients'],range(17))
            self.assertTrue(0<item['last_activity']<=int(time.time()))
            sessions[item['id']]=item
        return sessions

    def test_shared_input_geometry_and_stop(self):
        self.start()
        self.assertEqual(self.metadata(),{})
        self.assertEqual(self.metadata('ls'),{})
        a=Terminal(self.env)
        b=None
        try:
            a.until(b'READY> ')
            a.send(b'stty -echo')
            a.until(b'READY> ')
            a.send(b'x=kept; echo ONLY-IN-SCREEN-$$')
            initial=a.until(b'READY> ')
            pid=int(re.search(rb'ONLY-IN-SCREEN-(\d+)',initial)[1])
            b=Terminal(self.env,op='resume',geometry=(29,95,950,580))
            screen=b.until(b'\x1b[?25h')
            self.assertIn(f'ONLY-IN-SCREEN-{pid}'.encode(),screen)
            self.assertNotIn(b'ONLY-IN-SCREEN',self.command('list','--json').stdout)
            item=self.metadata()[SESSION]
            self.assertEqual((item['pid'],item['host'],item['user'],item['port']),(pid,'','',0))
            self.assertEqual((item['clients'],item['rows'],item['cols']),(2,24,80))
            self.assertNotIn(b'777;PawSSH;',screen)
            for active,tag,rows,cols in ((a,'first',24,80),(b,'second',29,95)):
                active.send(f'echo {tag}-$x-$$'.encode())
                expected=f'{tag}-kept-{pid}'.encode()
                for t in (a,b):
                    result=t.until(expected)
                    self.assertNotIn(b'ONLY-IN-SCREEN',result)
                item=self.metadata()[SESSION]
                self.assertEqual((item['clients'],item['rows'],item['cols']),(2,rows,cols))
            b.set_size((32,110,1100,640))
            wait_for(lambda:self.metadata()[SESSION]['cols']==110)
            b.detach(True)
            b=None
            wait_for(lambda:self.metadata()[SESSION]['clients']==1)
            self.assertEqual(self.metadata()[SESSION]['cols'],80)
            a.send(b'echo still-running-$$')
            a.until(f'still-running-{pid}'.encode())
            b=Terminal(self.env,op='resume')
            b.until(b'\x1b[?25h')
            self.assertEqual(self.command('stop',SESSION[:8]).returncode,0)
            for t in (a,b):
                self.assertEqual(t.p.wait(timeout=3),0)
            self.assertEqual(self.metadata(),{})
        finally:
            a.detach()
            if b: b.detach()

    def test_group_takeover_does_not_type_into_siblings(self):
        self.start()
        env = dict(self.env, PAWSSH_VIEWPORT='1', PICO_GROUP_RESIZE='1')
        peers = []
        def view(token, mobile):
            peer = Terminal(env, session=token, op='resume' if mobile else 'attach',
                            geometry=(16,40,400,320) if mobile else (24,80,800,480))
            peers.append(peer)
            first = peer.until(b'\x07')
            self.assertTrue(first.startswith(b'\x1b]777;PawSSH;size;80;24;'+(b'4' if mobile else b'5')+b'\x07'))
            if not mobile and b'READY> ' not in first:
                peer.until(b'READY> ')
            return peer
        try:
            sibling = 'b'*32
            left, right = view(SESSION,False), view(sibling,False)
            phone_left, phone_right = view(SESSION,True), view(sibling,True)
            for _ in range(2):
                phone_left.send(b'echo PHONE')
                left.until(b'size;40;16;4\x07')
                phone_right.set_size((15,37,0x8000|370,0x8000|300))
                right.until(b'size;37;15;4\x07')
                phone_right.until(b'size;37;15;5\x07')
                phone_right.set_size((15,37,370,300))
                self.assertEqual([self.metadata()[t]['cols'] for t in (SESSION,sibling)],[40,37])
                right.send(b'echo DESKTOP')
                phone_right.until(b'size;80;24;4\x07')
                left.set_size((24,80,0x8000|800,0x8000|480))
                phone_left.until(b'size;80;24;4\x07')
                left.set_size((24,80,800,480))
                self.assertEqual([self.metadata()[t]['cols'] for t in (SESSION,sibling)],[80,80])
            self.assertNotIn(b'PHONE',right.until(b'DESKTOP'))
        finally:
            for peer in peers:
                peer.detach()

    def test_last_input_switches_grid_before_pty_write(self):
        self.start()
        self.assertEqual(self.command('resize-status').returncode,0)
        (self.base/'read-size.py').write_text("""import os,tty,fcntl,termios,struct
tty.setraw(0)
os.write(1,b'GRID-READER')
while True:
    key=os.read(0,1)
    if not key: break
    ws=fcntl.ioctl(0,termios.TIOCGWINSZ,bytes(8))
    size=' '.join(str(n) for n in struct.unpack('HHHH',ws))
    os.write(1,b'KEY-'+key+b':'+size.encode()+b'!')
""")
        env={**self.env,'PAWSSH_VIEWPORT':'1'}
        def size(cols,rows,owner):
            return f'\x1b]777;PawSSH;size;{cols};{rows};{owner}\x07'.encode()
        def geometry():
            info=self.metadata()[SESSION]
            return info['cols'],info['rows']
        a=Terminal(env)
        b=c=None
        try:
            self.assertTrue(a.until(b'READY> ').startswith(size(80,24,1)))
            a.set_size((26,88,880,520))
            a.until(size(88,26,1))
            a.send(b'python3 -I read-size.py')
            a.until(b'GRID-READER')
            b=Terminal(env,op='resume',geometry=(14,40,400,280))
            initial=b.until(b'\x1b[?25h')
            self.assertTrue(initial.startswith(size(88,26,0)))
            self.assertIn(b'GRID-READER',initial)
            self.assertEqual(geometry(),(88,26))
            # A passive peer's window events must only update its cached size.
            b.set_size((18,49,490,360))
            time.sleep(.06)
            self.assertEqual(geometry(),(88,26))
            os.write(a.master,b'a')
            for viewer in (a,b):
                self.assertNotIn(b'777;PawSSH;',viewer.until(b'KEY-a:26 88 880 520!'))
            os.write(b.master,b'b')
            for viewer,owner in ((a,0),(b,1)):
                self.assertTrue(viewer.until(b'KEY-b:18 49 490 360!').startswith(size(49,18,owner)))
            self.assertEqual(geometry(),(49,18))
            # A third, newer observer must not outrank the previous writer.
            c=Terminal(env,op='resume',geometry=(28,90,900,560))
            self.assertTrue(c.until(b'\x1b[?25h').startswith(size(49,18,0)))
            a.set_size((28,90,900,560))
            time.sleep(.06)
            self.assertEqual(geometry(),(49,18))
            b.set_size((19,51,510,380))
            for viewer,owner in ((a,0),(b,1),(c,0)):
                viewer.until(size(51,19,owner))
            b.detach()
            b=None
            for viewer,owner in ((a,1),(c,0)):
                viewer.until(size(90,28,owner))
            self.assertEqual(geometry(),(90,28))
            # Different owners with an identical grid still require role events.
            os.write(c.master,b'c')
            for viewer,owner in ((a,0),(c,1)):
                self.assertTrue(viewer.until(b'KEY-c:28 90 900 560!').startswith(size(90,28,owner)))
            a.detach()
            a=None
            c.detach()
            c=None
            wait_for(lambda:self.metadata()[SESSION]['clients']==0)
            a=Terminal(env,op='resume',geometry=(21,63,630,420))
            self.assertTrue(a.until(b'\x1b[?25h').startswith(size(63,21,1)))
            self.assertEqual(geometry(),(63,21))
        finally:
            for viewer in (a,b,c):
                if viewer: viewer.detach()

    def test_simultaneous_input(self):
        self.start()
        (self.base/'duplex.py').write_text("""import os,tty
tty.setraw(0)
os.write(1,b'BEGIN-DUPLEX')
data=bytearray()
while len(data)<8192:
    data.extend(os.read(0,8192-len(data)))
os.write(1,('COUNTS=%d,%d' % (data.count(b'a'),data.count(b'b'))).encode())
""")
        one=Terminal(self.env)
        two=None
        try:
            one.until(b'READY> ')
            one.send(b'python3 -I duplex.py')
            one.until(b'BEGIN-DUPLEX')
            two=Terminal(self.env,op='resume')
            two.until(b'BEGIN-DUPLEX')
            for _ in range(32):
                os.write(one.master,b'a'*128)
                os.write(two.master,b'b'*128)
            for t in (one,two): t.until(b'COUNTS=4096,4096')
            self.assertEqual(self.command('end',SESSION).returncode,0)
            for t in (one,two): self.assertEqual(t.p.wait(timeout=3),0)
        finally:
            one.detach()
            if two: two.detach()

    def test_idle_handshake_expires_without_other_io(self):
        self.start()
        with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as idle:
            idle.settimeout(6)
            idle.connect(str(self.sock))
            # No other client or PTY should be needed to wake the timer.
            self.assertFalse(select.select([idle], [], [], .1)[0])
            self.assertEqual(idle.recv(1), b'')
        self.assertEqual(self.command('status').returncode, 0)

    def test_fanout_keeps_snapshot_and_live_bytes_in_order(self):
        # A viewer can receive its snapshot and the first live packet in
        # adjacent turns. Both readers must then see the exact same stream.
        script = self.base/'fanout'
        script.write_text(r"""#!/usr/bin/env python3
import os, tty
tty.setraw(0)
os.write(1, b'START')
os.read(0, 1)
data = memoryview(bytes(range(256))*256 + b'FANOUT-END')
while data:
    data = data[os.write(1, data):]
os.read(0, 1)
""")
        script.chmod(0o700)
        self.env['SHELL'] = str(script)
        self.start()
        primary = Terminal(self.env)
        self.addCleanup(primary.detach)
        primary.until(b'START')
        with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as viewer:
            viewer.settimeout(3)
            viewer.connect(str(self.sock))
            viewer.sendall(b'R'+SESSION.encode()+struct.pack('HHHH', 24, 80, 960, 480))
            self.assertEqual(viewer.recv(1), b'K')
            os.write(primary.master, b'x')
            expected = bytes(range(256))*256 + b'FANOUT-END'
            self.assertEqual(primary.until(b'FANOUT-END'), expected)
            data = bytearray()
            while not data.endswith(b'FANOUT-END'):
                packet = viewer.recv(16384)
                self.assertTrue(packet)
                data.extend(packet)
            snapshot, marker, live = data.partition(b'\x1b[?25h')
            self.assertIn(b'START', snapshot)
            self.assertTrue(marker)
            self.assertEqual(live, expected)

    def test_wrapped_history_preserves_style_and_control_boundaries(self):
        # A grid wider than the mirror limit exercises the text ring directly.
        script = self.base/'history'
        script.write_text(r"""#!/usr/bin/env python3
import os, tty
tty.setraw(0)
data = memoryview(b'\x1b[36m' + (b'a'*77 + b'\r\n')*950 +
                  b'\x1b[31m' + (b'b'*41 + b'\x1b[1mC\x1b[22m\r\n')*18 +
                  b'abcdefgh\x1b]52;c;PRIVATE\x07ijklmnop\r\n' +
                  b'1234567#DA\x1b[33mTA:TRANSFER\r\n' + '完成'.encode() + b'END')
while data:
    data = data[os.write(1, data):]
os.read(0, 1)
""")
        script.chmod(0o700)
        self.env['SHELL'] = str(script)
        self.start()
        geometry = (24, 513, 0, 0)
        primary = Terminal(self.env, geometry=geometry)
        self.addCleanup(primary.detach)
        primary.until(b'END')
        peer = Terminal(self.env, geometry=geometry, op='resume')
        self.addCleanup(peer.detach)
        data = peer.until(b'END')
        self.assertTrue(data.startswith(b'\x1b[36m' + b'a'*77 + b'\r\n'))
        self.assertIn(b'\x1b[31m'+(b'b'*41+b'\x1b[1mC\x1b[22m\r\n')*18, data)
        self.assertTrue(data.endswith(b'abcdefghijklmnop\r\n' + '完成END'.encode()))
        self.assertNotIn(b'PRIVATE', data)
        self.assertNotIn(b'TRANSFER', data)

    def test_slow_viewer_catches_up_without_blocking_primary(self):
        self.start()
        script=self.base/'stream.py'
        script.write_text("""import os
for n in range(512):
    os.write(1,b'X'*4096)
os.write(1,b'\\r\\nSTREAM-FINISHED\\r\\n')
""")
        fast=Terminal(self.env)
        try:
            fast.until(b'READY> ')
            fast.send(b'stty -echo')
            fast.until(b'READY> ')
            with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as stalled:
                stalled.settimeout(4)
                stalled.connect(str(self.sock))
                stalled.sendall(b'R'+SESSION.encode()+struct.pack('HHHH',18,62,550,440)+b'\x01')
                self.assertEqual(stalled.recv(1),b'K')
                fast.send(b'python3 -I stream.py')
                output=fast.until(b'STREAM-FINISHED',timeout=12)
                self.assertEqual(output.count(b'X'),2*1024*1024)
                self.assertEqual(self.metadata()[SESSION]['clients'],2)
                backlog=bytearray()
                while b'STREAM-FINISHED' not in backlog:
                    part=stalled.recv(16384)
                    self.assertTrue(part)
                    backlog.extend(part)
                    self.assertLess(len(backlog),2*1024*1024)
                self.assertIn(b'\x1b]777;PawSSH;size;80;24;0\x07\x18\x1bc',backlog)
                stalled.sendall(b'Decho AFTER-RESYNC\r')
                fast.until(b'AFTER-RESYNC')
        finally:
            fast.detach()

    def test_viewer_limits_leave_management_available(self):
        self.start()
        term=Terminal(self.env)
        try:
            term.until(b'READY> ')
            for i in range(16):
                peer=socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET)
                self.addCleanup(peer.close)
                peer.settimeout(2)
                peer.connect(str(self.sock))
                peer.sendall(b'R'+SESSION.encode()+struct.pack('HHHH',24,80,960,480))
                self.assertEqual(peer.recv(1),b'K' if i<15 else b'L')
            self.assertEqual(self.metadata()[SESSION]['clients'],16)
            self.assertEqual(self.command('stop','--all').returncode,0)
            self.assertEqual(term.p.wait(timeout=3),0)
            self.assertEqual(self.metadata(),{})
        finally:
            term.detach()

    def prepare(self, target, password, session=SESSION):
        return subprocess.run([SERVER,'prepare-jump',session,*target],input=password,
                              env=self.env,capture_output=True,timeout=3)

    def test_legacy_daemon_receives_no_password(self):
        self.sock.parent.mkdir(mode=0o700)
        with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as old:
            old.settimeout(2)
            old.bind(str(self.sock))
            self.sock.chmod(0o600)
            old.listen(2)
            command=[SERVER,'prepare-jump',SESSION,'127.0.0.1','1','fixture']
            with subprocess.Popen(command,env=self.env,stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE,stderr=subprocess.PIPE) as client:
                client.stdin.write(secrets.token_hex(15).encode())
                client.stdin.close()
                conn,_=old.accept()
                with conn:
                    conn.settimeout(2)
                    self.assertEqual(conn.recv(65536),b'V')
                    conn.send(b'E')
                self.assertNotEqual(client.wait(timeout=3),0)
                self.assertEqual(client.stdout.read(),b'')
                self.assertFalse(select.select([old],[],[],.05)[0])

    def test_prepare_password_validation_and_unauthorized_read(self):
        self.start()
        target=('127.0.0.1','1','dev')
        for bad in (b'',b'\0',b'one\ntwo',b'one\rtwo',b'a'*4097):
            self.assertNotEqual(self.prepare(target,bad).returncode,0)
        if not shutil.which('ssh'):
            self.skipTest('OpenSSH client needed')
        password=secrets.token_hex(24).encode()
        result=self.prepare(target,password)
        self.assertEqual((result.returncode,len(result.stdout),len(result.stderr)),(0,0,0))
        self.assertEqual(self.metadata(),{})
        self.assertNotEqual(self.prepare(target,password).returncode,0)
        # Even the right prompt and UID are insufficient. The requester must
        # be the actual helper child of the OpenSSH process owning the ticket.
        with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as raw:
            raw.settimeout(1)
            raw.connect(str(self.sock))
            raw.sendall(b"Udev@127.0.0.1's password: ")
            self.assertEqual(raw.recv(1),b'')
        deny=subprocess.run([SERVER,"dev@127.0.0.1's password: "],capture_output=True,
                            env={**self.env,'RELAY_ASKPASS_HELPER':'1'},timeout=3)
        self.assertNotEqual(deny.returncode,0)
        self.assertEqual(deny.stdout,b'')
        wrong=Terminal(self.env,op='jump',args=('127.0.0.1','1','other'))
        try:
            self.assertNotEqual(wrong.p.wait(timeout=2),0)
        finally:
            wrong.detach()
        self.assertEqual(self.metadata(),{})
        self.assertEqual(self.prepare(target,b'a'*4096).returncode,0)
        self.assertEqual(self.command('end',SESSION).returncode,0)
        self.assertEqual(self.prepare(target,password).returncode,0)
        for path in self.base.rglob('*'):
            if path.is_file():
                self.assertNotIn(password,path.read_bytes())

    @unittest.skipUnless(shutil.which('ssh') and importlib.util.find_spec('asyncssh'),
                         'optional local OpenSSH/AsyncSSH integration test')
    def test_real_openssh_prepare_host_key_and_replay(self):
        import asyncssh
        # Ephemeral credentials, host key and loopback port. This fixture never
        # authenticates a real account, invokes a remote shell, or logs secrets.
        password=secrets.token_hex(18)
        attempts=[]
        connections=[]
        paths=[]
        class Auth(asyncssh.SSHServer):
            def connection_made(self, conn):
                connections.append(conn)
            def begin_auth(self,username):
                return True
            def password_auth_supported(self):
                return True
            def validate_password(self,username,provided):
                ok=username=='fixture' and secrets.compare_digest(password,provided)
                attempts.append(ok)
                return ok
        async def client(proc):
            import shlex
            paths.append(shlex.split(proc.command)[-1])
            proc.stdout.write('\x1b]7;file://localhost/tmp/test%20%27%24HOME%23%25\x07')
            proc.stdout.write('REAL-SSH-READY\r\n')
            await proc.stdin.readline()
            proc.exit(0)
        async def run_server():
            key=asyncssh.generate_private_key('ssh-ed25519')
            return await asyncssh.create_server(Auth,'127.0.0.1',0,server_host_keys=[key],
                                                process_factory=client,sftp_factory=asyncssh.SFTPServer)
        loop=asyncio.new_event_loop()
        server=loop.run_until_complete(run_server())
        thread=threading.Thread(target=loop.run_forever,daemon=True)
        thread.start()
        target=('127.0.0.1',str(server.get_port()),'fixture')
        (self.base/'.ssh').mkdir(mode=0o700)
        self.start()
        try:
            for i,answer in enumerate((b'no',b'yes',None)):
                sid=f'{i+1:032x}'
                chosen=password if i<2 else secrets.token_hex(17)
                self.assertEqual(self.prepare(target,chosen.encode(),sid).returncode,0)
                term=Terminal(self.env,sid,op='jump',args=target)
                try:
                    if answer is not None:
                        question=term.until(b'yes/no')
                        self.assertIn(b'fingerprint',question)
                        self.assertEqual(attempts,[])
                        term.send(answer)
                    if answer==b'no':
                        self.assertEqual(term.p.wait(timeout=4),0)
                        self.assertEqual(attempts,[])
                    elif answer==b'yes':
                        visible=term.until(b'REAL-SSH-READY')
                        self.assertNotIn(password.encode(),visible)
                        self.assertEqual(attempts,[True])
                        # SFTP version negotiation travels on its own channel,
                        # over the same authenticated gateway master.
                        probe=subprocess.run([SERVER,'sftp',sid],env=self.env,timeout=5,
                                             input=struct.pack('>IBI',5,1,3),capture_output=True)
                        # AsyncSSH closes its SFTP channel without an exit-status.
                        self.assertEqual(len(probe.stdout),4+struct.unpack(">I",probe.stdout[:4])[0])
                        self.assertEqual(probe.stdout[4:9],struct.pack('>BI',2,3))
                        self.assertEqual(attempts,[True])
                        self.assertNotEqual(self.command('sftp','0'*32).returncode,0)
                        pid=self.metadata()[sid]['pid']
                        for key in ('cmdline','environ'):
                            self.assertNotIn(password.encode(),Path(f'/proc/{pid}/{key}').read_bytes())
                        self.assertNotIn(password.encode(),self.command('list','--json').stdout)
                        other=Terminal(self.env,sid,op='resume')
                        try:
                            snapshot=other.until(b'REAL-SSH-READY')
                            self.assertNotIn(password.encode(),snapshot)
                            self.assertEqual(self.metadata()[sid]['clients'],2)
                            sibling = Terminal(self.env,'a'*32,op='split',args=(sid,))
                            self.addCleanup(sibling.detach)
                            sibling.until(b'REAL-SSH-READY')
                            self.assertEqual(paths, ['', "/tmp/test '$HOME#%"])
                            self.assertEqual(attempts, [True])
                            self.assertEqual(self.command('end',sid).returncode,0)
                            again=Terminal(self.env,'b'*32,op='split',args=('a'*32,))
                            try:
                                again.until(b'REAL-SSH-READY')
                                self.assertEqual(paths[-1],"/tmp/test '$HOME#%")
                                self.assertEqual(attempts,[True])
                                self.assertEqual(self.command('end','b'*32).returncode,0)
                                self.assertEqual(self.command('end','a'*32).returncode,0)
                            finally:
                                again.detach()
                            self.assertEqual(other.p.wait(timeout=4),0)
                            self.assertEqual(term.p.wait(timeout=4),0)
                        finally:
                            other.detach()
                    else:
                        self.assertEqual(term.p.wait(timeout=4),0)
                        self.assertEqual(attempts,[True,False])
                finally:
                    term.detach()
            self.assertTrue((self.base/'.ssh/known_hosts').is_file())
            for path in self.base.rglob('*'):
                if path.is_file():
                    self.assertNotIn(password.encode(),path.read_bytes())
        finally:
            async def shutdown():
                # A detached OpenSSH master otherwise keeps its idle timer alive.
                for conn in connections: conn.close()
                server.close()
                await server.wait_closed()
            asyncio.run_coroutine_threadsafe(shutdown(),loop).result(timeout=3)
            loop.call_soon_threadsafe(loop.stop)
            thread.join(timeout=3)
            loop.close()

    def test_jump_rejects_malformed_fields(self):
        self.start()
        fields = (('server:bad@host', '22', 'dev'), ('-oFoo', '22', 'dev'),
                  ('[::1', '22', 'dev'), ('[host]', '22', 'dev'),
                  ('hostname;exit', '22', 'dev'), ('host name', '22', 'dev'),
                  ('host', '22', ''), ('host', '22', '-oFoo'),
                  ('host', '22', 'dev:foo'), ('host', '22', '用户'),
                  ('host', '22', 'x'*256), ('h'*256, '22', 'dev'))
        for args in fields:
            self.assertEqual(self.command('jump', SESSION, *args).returncode, 64, args)
        for port in ('', '-1', '0', '65536', '2.3', ' 22', '22x', '+22', '0x16'):
            self.assertEqual(self.command('jump', SESSION, 'host', port, 'dev').returncode, 64)
        self.assertEqual(self.command('jump', SESSION[:8], 'host', '22', 'dev').returncode, 64)
        self.assertEqual(self.command('jump', SESSION, 'host', '22', 'dev', 'extra').returncode, 64)
        # The server must reject malformed data even if a client skips CLI validation.
        base = b'J'+SESSION.encode()+struct.pack('HHHH',24,80,960,480)
        for tail in (b'',struct.pack('256s6s256s', b'h'*256, b'22', b'ali'),
                     struct.pack('256s6s256s', b'host', b'0', b'ali'),
                     struct.pack('256s6s256s', b'host', b'22', b'-invalid')):
            with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as s:
                s.settimeout(1)
                s.connect(str(self.sock))
                s.sendall(base+tail)
                self.assertEqual(s.recv(1),b'E')
        self.assertEqual(self.sessions(),{})

    def image_jump(self, parts):
        # Exercise jump -> execvp("ssh") -> real PTY without logging into a host.
        # Each one-byte input releases one block at an exact protocol boundary.
        for i, part in enumerate(parts):
            (self.base/f'part-{i}').write_bytes(part)
        ssh = self.base/'ssh'
        ssh.write_text('''#!/usr/bin/env python3
import os, sys, tty
assert sys.argv[-3:-1] == ['--','image.invalid'] and sys.argv[-1].startswith('exec sh -c ')
tty.setraw(0)
os.write(1, b'IMAGE-READY\\r\\n')
i = 0
while os.read(0,1):
    with open(f'part-{i}', 'rb') as f:
        part = memoryview(f.read())
    while part:
        part = part[os.write(1,part):]
    i += 1
''')
        ssh.chmod(0o700)
        self.env['PATH'] = str(self.base)+':'+self.env['PATH']
        self.start()
        env = {**self.env,'PAWSSH_VIEWPORT':'1'}
        primary = Terminal(env,op='jump',args=('image.invalid','22','dev'))
        self.addCleanup(lambda: primary.detach() if primary.p.poll() is None else None)
        primary.until(b'IMAGE-READY\r\n')
        return primary

    @staticmethod
    def png_packets():
        # Neovim vim.ui.img sends direct PNG in 4096-character APC chunks;
        # even one encoded packet is larger than Linux's usual 4095-byte read.
        def chunk(kind, data):
            return (struct.pack('>I',len(data))+kind+data+
                    struct.pack('>I',zlib.crc32(kind+data)))
        header=struct.pack('>IIBBBBB',512,512,8,2,0,0,0)
        pixels=(b'\0'+bytes(range(256))*6)*512
        png=(b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',header)+
             chunk(b'IDAT',zlib.compress(pixels,0))+chunk(b'IEND',b''))
        data=base64.b64encode(png)
        packets=[]
        for i in range(0,len(data),4096):
            args=b'a=t,f=100,t=d,i=7,q=2,' if not i else b''
            more=b'1' if i+4096<len(data) else b'0'
            packets.append(b'\x1b_G'+args+b'm='+more+b';'+data[i:i+4096]+b'\x1b\\')
        return packets

    def test_jump_resume_after_long_utf8_row_still_delivers_echo(self):
        # Full-screen programs move the cursor for many frames without LF.
        # The last byte of 话 is 0x9d (OSC when misread as an 8-bit control).
        prefix = b'\x1b[?1049h' + b'\x1b[Habcdefgh' * 540 + '话'.encode()
        echo = b'\x1b[7;3Habc'
        primary = self.image_jump([prefix, echo])
        os.write(primary.master, b'x')
        self.assertEqual(primary.until(prefix), prefix)
        joining = Terminal(self.env, op='resume')
        try:
            joining.until(b'\x1b[?25h')
            os.write(joining.master, b'y')
            self.assertIn(echo, primary.until(echo))
            self.assertEqual(joining.until(echo, timeout=1), echo)
        finally:
            joining.detach()

    def test_jump_resume_inside_utf8_after_overflow_skips_only_the_suffix(self):
        glyph = '话'.encode()
        first = b'x' * 4096 + glyph[:2]
        primary = self.image_jump([first, glyph[2:] + b'ALIVE'])
        os.write(primary.master, b'x')
        self.assertEqual(primary.until(first), first)
        joining = Terminal(self.env, op='resume')
        try:
            joining.until(b'\x1b[?25h')
            os.write(joining.master, b'y')
            # The joiner took ownership. Notify the original viewer only
            # after the last continuation byte has completed the glyph.
            self.assertEqual(primary.until(b'ALIVE'),
                             glyph[2:] + b'\x1b]777;PawSSH;size;80;24;0\x07ALIVE')
            self.assertEqual(joining.until(b'ALIVE'), b'ALIVE')
        finally:
            joining.detach()

    def test_jump_apc_resume_does_not_expose_an_unframed_suffix(self):
        frame=self.png_packets()[0]
        splits=[1,2,4095,len(frame)-1]  # ESC | _G, ESC_ | G, payload, ESC | backslash
        primary=self.image_jump([part for cut in splits for part in
                                 (frame[:cut],frame[cut:]+b'NEXT\r\n')])
        for cut in splits:
            os.write(primary.master,b'x')
            self.assertEqual(primary.until(frame[:cut]),frame[:cut])
            joining=Terminal(self.env,op='resume')
            try:
                replay=joining.until(b'\x1b[?25h')
                self.assertNotIn(b'iVBOR',replay)
                os.write(primary.master,b'x')
                self.assertEqual(primary.until(b'NEXT\r\n'),frame[cut:]+b'NEXT\r\n')
                tail=joining.until(b'NEXT\r\n')
                self.assertEqual(tail,b'NEXT\r\n',f'resume after byte {cut}: {len(tail)-6} stray bytes')
            finally:
                joining.detach()

    def test_jump_apc_resize_is_not_injected_into_base64(self):
        frame=self.png_packets()[0]
        primary=self.image_jump([frame[:4095],frame[4095:]+b'NEXT\r\n'])
        os.write(primary.master,b'x')
        prefix=primary.until(frame[:4095])
        primary.set_size((33,95,950,660))
        wait_for(lambda:self.metadata()[SESSION]['cols']==95)
        os.write(primary.master,b'x')
        delivered=prefix+primary.until(b'NEXT\r\n')
        self.assertTrue(delivered.startswith(frame),'notice interrupted a Kitty graphics packet')
        self.assertIn(b'\x1b]777;PawSSH;size;95;33;1\x07',delivered[len(frame):])

    def test_jump_apc_reconnect_inside_oversized_packet(self):
        # An oversized control string may span many reads, with its final
        # ESC and backslash split too. Do not replay or cache the payload.
        prefix=b'\x1b_Ga=t,f=100,t=d,i=5,q=2;iVBORw0KGgoA'
        primary=self.image_jump([prefix,b'A'*400000+b'\x1b',b'\\\x1b[32mRESUMED\x1b[m\r\n'])
        os.write(primary.master,b'x')
        primary.until(prefix)
        primary.detach(abrupt=True)
        wait_for(lambda:self.metadata()[SESSION]['clients']==0)
        resumed=Terminal(self.env,op='resume')
        try:
            self.assertNotIn(b'iVBOR',resumed.until(b'\x1b[?25h'))
            os.write(resumed.master,b'xx')
            live=resumed.until(b'RESUMED\x1b[m\r\n')
            self.assertTrue(live==b'\x1b[32mRESUMED\x1b[m\r\n',f'{len(live)} bytes after reconnect')
        finally:
            resumed.detach()

    def test_jump_apc_slow_resync_preserves_fast_viewer(self):
        packets=self.png_packets()
        # Keep an APC open when the slow reader requests its new screen.
        part=b''.join(packets[:-2])+packets[-2][:4095]
        rest=packets[-2][4095:]+packets[-1]+b'NEXT\r\n'
        primary=self.image_jump([part,rest])
        with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as stalled:
            stalled.settimeout(5)
            stalled.connect(str(self.sock))
            stalled.sendall(b'R'+SESSION.encode()+struct.pack('HHHH',24,80,960,480)+b'\x01')
            self.assertEqual(stalled.recv(1),b'K')
            os.write(primary.master,b'x')
            received=bytearray()
            deadline=time.monotonic()+8
            while len(received)<len(part) and time.monotonic()<deadline:
                if select.select([primary.master],[],[],.1)[0]:
                    received.extend(os.read(primary.master,65536))
            self.assertTrue(received==part,'fast client lost a PNG fragment')
            backlog=bytearray()
            while b'\x1b[?25h' not in backlog.split(b'\x18\x1bc')[-1] or b'\x18\x1bc' not in backlog:
                data=stalled.recv(16384)
                self.assertTrue(data)
                backlog.extend(data)
                self.assertLess(len(backlog),len(part))
            os.write(primary.master,b'x')
            self.assertEqual(primary.until(b'NEXT\r\n'),rest)
            after=bytearray()
            while not after.endswith(b'NEXT\r\n'):
                data=stalled.recv(16384)
                self.assertTrue(data)
                after.extend(data)
                self.assertLessEqual(len(after),len(rest))
            self.assertEqual(bytes(after),packets[-1]+b'NEXT\r\n',
                             'base64 tail sent after the snapshot without its APC prefix')

    @unittest.skipUnless(shutil.which("tic") and shutil.which("infocmp"), "requires ncurses tools")
    def test_terminfo_jump_installs_at_destination_only(self):
        # Run just the fixed jump command in a separate simulated home.
        target = self.base / "remote home"
        target.mkdir()
        ssh = self.base / "ssh"
        ssh.write_text("""#!/bin/sh
for last do :; done
export HOME="$HOME/remote home"
exec /bin/sh -c "$last"
""")
        ssh.chmod(0o700)
        shell = self.base / 'shell'
        shell.write_text('#!/bin/sh\nprintf "LOGIN=%s FINISHED\\n" "$TERM"\nread -r line\n')
        self.env['PATH'] = str(self.base) + ':' + self.env['PATH']
        self.start()
        args = ('test.invalid', '22', 'user')
        for i in range(2):
            term = Terminal(self.env, session=str(i)*32, op='jump', args=args)
            try:
                term.until(b'LOGIN=xterm-pico FINISHED')
                self.assertFalse((self.base / '.terminfo').exists())
                entry, = (target / '.terminfo').glob('*/xterm-pico')
                stat_now = entry.stat()
                if i:
                    self.assertEqual((stat_now.st_ino, stat_now.st_mtime_ns), original)
                else:
                    original = (stat_now.st_ino, stat_now.st_mtime_ns)
                term.send(b'exit')
            finally:
                term.detach()

    def test_terminfo_unavailable_keeps_a_usable_shell(self):
        blocked = self.base / '.terminfo'
        blocked.write_bytes(b'user data')
        self.start()
        term = Terminal(self.env)
        try:
            term.until(b'READY> ')
            term.send(b'echo ACTIVE-$TERM')
            term.until(b'ACTIVE-xterm-256color')
            self.assertEqual(blocked.read_bytes(), b'user data')
        finally:
            term.detach()

    def test_jump_persistent_ssh(self):
        # The fake gateway client reports argv and terminal state; it makes no network connection.
        ssh = self.base/'ssh'
        ssh.write_text('''#!/usr/bin/env python3
import os,signal,sys,termios,tty
assert 'SSH_AUTH_SOCK' not in os.environ
assert os.environ['SSH_ASKPASS_REQUIRE']=='never'
assert os.environ['TERM_PROGRAM']=='pico'
assert 'TERM_PROGRAM_VERSION' not in os.environ
assert all(os.isatty(i) for i in (0,1,2))
assert sys.argv[-1].startswith('exec sh -c ') and 'xterm-pico' in sys.argv[-1]
print('ARGV='+'|'.join(sys.argv[1:-1]),flush=True)
def size(*args):
    cols, rows=os.get_terminal_size()
    print('GEOMETRY',rows,cols,flush=True)
signal.signal(signal.SIGWINCH,size)
size()
old=termios.tcgetattr(0)
tty.setcbreak(0)
print('Password: ',end='',flush=True)
data=b''
while not data.endswith(b'\\n'):
    data+=os.read(0,1)
termios.tcsetattr(0,termios.TCSANOW,old)
print('LOGGED IN',os.getpid(),flush=True)
while input()!='exit':
    print('ALIVE',os.getpid(),flush=True)
''')
        ssh.chmod(0o700)
        self.env.update(PATH=str(self.base)+':'+self.env['PATH'], SSH_AUTH_SOCK='unused')
        self.start()
        target=('[2001:db8::5]','2222','foo_bar-1.test')
        term=Terminal({**self.env,'PAWSSH_VIEWPORT':'1'},op='jump',args=target)
        try:
            out=term.until(b'Password: ')
            self.assertTrue(out.startswith(b'\x1b]777;PawSSH;size;80;24;1\x07'))
            self.assertIn(b'ARGV=-tt|-oStrictHostKeyChecking=ask|-oForwardAgent=no|'
                          b'-oClearAllForwardings=yes|-oServerAliveInterval=30|-oSendEnv=TERM_PROGRAM|-p|2222|-l|'
                          b'foo_bar-1.test|-S|',out)
            self.assertIn(b'GEOMETRY 24 80',out)
            pid=self.sessions()[SESSION[:8]][0]
            info=self.metadata()[SESSION]
            self.assertEqual((info['host'],info['user'],info['port']),('2001:db8::5','foo_bar-1.test',2222))
            self.assertEqual((info['clients'],info['pid']),(1,pid))
            term.send(b'fixture-secret')
            term.until(f'LOGGED IN {pid}'.encode())
            term.set_size((31,90,960,512))
            term.until(b'GEOMETRY 31 90')
        finally:
            term.detach()
        wait_for(lambda: self.sessions()[SESSION[:8]][1]=='detached')
        for op, args in (('jump',('other','22','dev')),('attach',())):
            other=Terminal(self.env,op=op,args=args)
            try:self.assertEqual(other.p.wait(timeout=2),2)
            finally:other.detach()
        term=Terminal(self.env,op='resume',geometry=(30,99,1000,510))
        try:
            out=term.until(b'GEOMETRY 30 99')
            self.assertIn(f'LOGGED IN {pid}'.encode(),out)
            self.assertNotIn(b'fixture-secret',out)
            term.send(b'probe')
            term.until(f'ALIVE {pid}'.encode())
            self.assertEqual(self.command('end',SESSION).returncode,0)
            self.assertEqual(term.p.wait(timeout=2),0)
        finally:term.detach()
        wait_for(lambda:not Path('/proc/'+str(pid)).exists())
        self.assertEqual(self.sessions(),{})

    def test_jump_never_falls_back_to_gateway_shell(self):
        self.env['PATH']=str(self.base)
        self.start()
        term=Terminal(self.env,op='jump',args=('dev.local','65535','dev'))
        try:
            out=term.until(b'unable to start ssh on the gateway')
            self.assertNotIn(b'READY>',out)
            term.p.wait(timeout=2)
        finally:term.detach()
        self.assertEqual(self.sessions(),{})

    def test_jump_legacy_server(self):
        self.sock.parent.mkdir(mode=0o700)
        with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as old:
            old.bind(str(self.sock))
            self.sock.chmod(0o600)
            old.listen(1)
            old.settimeout(2)
            term=Terminal(self.env,op='jump',args=('127.0.0.1','1','dev'))
            try:
                conn,_=old.accept()
                with conn:
                    self.assertTrue(conn.recv(1024).startswith(b'J'+SESSION.encode()))
                    conn.sendall(b'E')
                    self.assertIn(b'restart pico-server.service',term.until(b'restart pico-server.service'))
                    self.assertEqual(term.p.wait(timeout=2),1)
            finally:term.detach()

    def test_origin_is_creation_only_and_opt_in(self):
        self.start()
        origin="测试手机".encode().hex()
        env=dict(self.env, PAWSSH_VIEWPORT='1', PICO_ORIGIN=origin)
        one=Terminal(env)
        self.addCleanup(one.detach)
        one.until(b'READY> ')
        two=Terminal(dict(env,PICO_ORIGIN='616263'),op='resume')
        self.addCleanup(two.detach)
        wait_for(lambda: self.metadata()[SESSION]['clients']==2)
        self.assertNotIn('origin_hex',self.metadata()[SESSION])
        self.env['PICO_ORIGINS']='1'
        data=json.loads(self.command('list','--json').stdout)
        self.assertEqual(data['sessions'][0]['origin_hex'],origin)

    def test_stop_and_list(self):
        self.start()
        self.assertEqual(self.sessions(),{})
        self.assertEqual(self.command('stop','--all').returncode,0)
        two_id=SESSION[:8]+'f'*24
        one=Terminal(self.env)
        two=Terminal(self.env,two_id,geometry=(31,99,1000,500))
        try:
            one.until(b'READY> ')
            one.send(b'echo not-for-list; echo PID=$$')
            pid=int(re.search(rb'PID=(\d+)',one.until(b'READY> '))[1])
            two.until(b'READY> ')
            self.assertEqual(two.detach(),3)
            wait_for(lambda: self.sessions()[two_id[:9]][1]=='detached')
            rows=self.sessions()
            self.assertEqual(rows,self.sessions('ls'))
            self.assertEqual(set(rows),{SESSION[:9],two_id[:9]})
            self.assertEqual(rows[SESSION[:9]],(pid,'attached',24,80))
            self.assertEqual(rows[two_id[:9]][1:],('detached',31,99))
            for arg in ('',SESSION[:7],'x'*8,'A'*8,SESSION+'a','--ALL','--all '):
                self.assertEqual(self.command('stop',arg).returncode,64)
            self.assertEqual(self.command('stop','--all','oops').returncode,64)
            self.assertEqual(self.command('stop','a'*8).returncode,4)
            self.assertIn(b'Ambiguous',self.command('stop',SESSION[:8]).stderr)
            # A malformed or ambiguous raw request must also fail in the daemon.
            for frame in (b'T',b'T0123456',b'T01234567',b'T01234567\0',b'X_',b'T'+b'f'*33):
                with socket.socket(socket.AF_UNIX,socket.SOCK_SEQPACKET) as raw:
                    raw.settimeout(1)
                    raw.connect(str(self.sock))
                    raw.sendall(frame)
                    self.assertIn(raw.recv(32),(b'E',b'M'))
            self.assertEqual(self.sessions(),rows)
            self.assertEqual(self.command('stop',two_id[:9]).returncode,0)
            self.assertEqual(self.sessions(),{SESSION[:8]:rows[SESSION[:9]]})
            self.assertEqual(self.command('stop',SESSION).returncode,0)
            self.assertEqual(one.p.wait(timeout=2),0)
            self.assertEqual(self.sessions(),{})
            self.assertEqual(self.command('stop',SESSION).returncode,4)
        finally:
            one.detach()
            if two.p.poll() is None:
                two.detach()
        self.assertEqual(self.command('status').returncode,0)

    def test_resume_hangup_and_stop_all(self):
        self.start()
        missing=Terminal(self.env,op='resume')
        try:
            self.assertEqual(missing.p.wait(timeout=2),4)
        finally:
            missing.detach()
        self.assertEqual(self.sessions(),{})
        term=Terminal(self.env)
        try:
            term.until(b'READY> ')
            term.send(b'export saved_var=restored')
            term.until(b'READY> ')
            pid=self.sessions()[SESSION[:8]][0]
        finally:
            # A lost outer PTY must not turn into exit 0, even without SIGHUP.
            os.close(term.master)
            os.close(term.slave)
        self.assertEqual(term.p.wait(timeout=2),3)
        wait_for(lambda: self.sessions()[SESSION[:8]][1]=='detached')
        term=Terminal(self.env,op='resume')
        try:
            term.until(b'READY> ')
            term.send(b'echo $saved_var-$$')
            term.until(f'restored-{pid}'.encode())
            other=Terminal(self.env,op='resume')
            try:
                other.until(f'restored-{pid}'.encode())
                self.assertEqual(self.metadata()[SESSION]['clients'],2)
            finally:
                other.detach()
            detached=Terminal(self.env,'f'*32)
            try:
                detached.until(b'READY> ')
            finally:
                detached.detach()
            wait_for(lambda: self.sessions()['f'*8][1]=='detached')
            self.assertEqual(self.command('stop','--all').returncode,0)
            self.assertEqual(term.p.wait(timeout=2),0)
        finally:
            term.detach()
        self.assertEqual(self.command('status').returncode,0)
        self.assertEqual(self.sessions(),{})
        for sid in (SESSION,'f'*32):
            missing=Terminal(self.env,sid,op='resume')
            try:
                self.assertEqual(missing.p.wait(timeout=2),4)
            finally:
                missing.detach()
        self.assertEqual(self.sessions(),{})

    def check_replay(self, output, expected, *, cursor=None, alternate=False):
        """Allow one generated cursor trailer, then strictly check the screen."""
        if alternate:
            self.assertTrue(output.startswith(b'\x1b[?1049h'))
            output = output[len(b'\x1b[?1049h'):]
        trailer = re.search(rb'\x1b\[([1-9][0-9]*);([1-9][0-9]*)H'
                            rb'\x1b\[([1-6]) q\x1b\[\?25([hl])', output)
        self.assertIsNotNone(trailer, 'missing complete snapshot cursor')
        row, col, shape, mode = trailer.groups()
        self.assertLessEqual(int(row), 24)
        self.assertLessEqual(int(col), 80)
        if cursor is not None:
            self.assertEqual((int(row), int(col), int(shape), mode == b'h'), cursor)
            self.assertEqual(trailer.end(), len(output))
        # A live shell may already have redrawn its prompt after the trailer.
        # Check those bytes too, without permitting another cursor command.
        output = output[:trailer.start()] + output[trailer.end():]
        parts = re.split(r'\x1b\[([0-9;:]*)m', output.decode('utf-8'))
        text = ''.join(parts[::2])
        self.assertNotRegex(text, r'[\x00-\x09\x0b\x0c\x0e-\x1f\x7f-\x9f]')
        # Evaluate the attributes on the text, allowing combined or separate
        # SGRs, empty resets, indexed colors and both RGB parameter formats.
        bold, fg, bg = False, None, None
        styles = [(bold, fg, bg)] * len(parts[0])
        for params, span in zip(parts[1::2], parts[2::2]):
            params = re.sub(r'([34]8:2):0?:', r'\1:', params)
            codes = iter(int(p or '0') for p in re.split('[;:]', params))
            for code in codes:
                if code == 0:
                    bold, fg, bg = False, None, None
                elif code in (1, 22):
                    bold = code == 1
                elif 30 <= code <= 37 or 90 <= code <= 97:
                    fg = code - (30 if code < 90 else 82)
                elif 40 <= code <= 47 or 100 <= code <= 107:
                    bg = code - (40 if code < 100 else 92)
                elif code == 39:
                    fg = None
                elif code == 49:
                    bg = None
                elif code in (38, 48):
                    mode = next(codes)
                    self.assertIn(mode, (2, 5))
                    color = next(codes) if mode == 5 else (next(codes), next(codes), next(codes))
                    if code == 38:
                        fg = color
                    else:
                        bg = color
            styles.extend([(bold, fg, bg)] * len(span))
        for label, style in expected.items():
            self.assertIn(label, text)
            pos = text.index(label)
            self.assertEqual(set(styles[pos:pos + len(label)]), {style}, label)
        return text

    def test_replay_preserves_styles_and_filters_controls(self):
        # Block the writer mid-CSI until the live client has seen the prefix.
        # This forces two separate reads without relying on sleep timing.
        script = self.base/'colors'
        script.write_text(r'''#!/usr/bin/env python3
import os, tty
tty.setraw(0)
os.write(1, b'\x1b[1;31mRED\x1b[mPLAIN\r\n\x1b[38;5;')
os.read(0, 1)
os.write(1, b'177mINDEXED\x1b[48;2;9;80;173mBACKGROUND\x1b[0m\r\n'
            b'\x1b[38:2::12:34:56mTRUECOLOR\x1b[39mDEFAULT\r\n'
            b'L\x1b]52;c;SECRET_CLIP\x07\x1b[6n'
            b'\x1b[>4;2m\x1b[?31m\x1b_Ga=T;SECRET_IMAGE\x1b\\'
            b'\x1bPSECRET_DCS\x1b\\R\r\n'
            b'::TR\x1b[31mZSZ:TRANSFER:R:1.2.1:1234567890111:0\x1b[m\r\n'
            b'#DA\x1b[32mTA:hidden_payload\x1b[0m\r\n')
os.write(1, 'edit旧\x1b[34m\b\b新\x1b[0m\r\n\x1b[1;32mPAW> '.encode())
os.read(0, 1)
''')
        script.chmod(0o700)
        self.env['SHELL'] = str(script)
        self.start()
        term = Terminal(self.env)
        try:
            term.until(b'\x1b[38;5;')
            term.send(b'')
            live = term.until(b'PAW> ')
            self.assertIn(b'SECRET_CLIP', live)
            self.assertIn(b'hidden_payload', live)
        finally:
            term.detach()
        wait_for(lambda: self.sessions()[SESSION[:8]][1] == 'detached')
        term = Terminal(self.env, op='resume')
        try:
            text = self.check_replay(term.until(b'\x1b[?25h'), {
                'RED': (True, 1, None),
                'PLAIN': (False, None, None),
                'INDEXED': (False, 177, None),
                'BACKGROUND': (False, 177, (9, 80, 173)),
                'TRUECOLOR': (False, (12, 34, 56), None),
                'DEFAULT': (False, None, None),
                '新': (False, 4, None),
                'PAW> ': (True, 2, None),
            })
            self.assertIn('LR', text)
            self.assertIn('edit新', text)
            for token in ('SECRET_', '::TRZSZ:', '#DATA:', 'hidden_payload'):
                self.assertNotIn(token, text)
        finally:
            term.detach()

    @unittest.skipUnless(shutil.which("zsh"), "Zsh required for prompt integration")
    def test_zsh_prompt_boundaries_follow_zle_redraws(self):
        self.env['SHELL'] = shutil.which('zsh')
        (self.base/'.zshrc').write_text(r"""
setopt promptsubst
branch=before
theme() { PS1='path $branch'$'\n> ' }
precmd_functions+=(theme)
refresh() { branch=after; zle reset-prompt }
zle -N refresh
bindkey '^G' refresh
""")
        self.start()
        term = Terminal(self.env)
        self.addCleanup(term.detach)
        idle = b'\x1b]7501;state=idle:app=zsh\x07'
        start = b'\x1b]133;A;redraw=1\x07'
        end = b'\x1b]133;B\x07'+idle
        self.assertIn(start+b'path before', term.until(end))
        term.send(b'false')
        result = term.until(end)
        for marker in (b'\x1b]133;C\x07', b'\x1b]7501;state=clear\x07',
                       b'\x1b]2;false\x07', b'\x1b]133;D;1\x07', start):
            self.assertEqual(result.count(marker), 1, result)
        os.write(term.master, b'\x07')
        self.assertIn(start+b'path after', term.until(end))
        for width in [170, 85, 40, 170]:
            term.set_size((20, width, width*8, 320))
            self.assertIn(start+b'path after', term.until(end))

    @unittest.skipUnless(shutil.which("zsh"), "Zsh required for prompt integration")
    def test_zsh_keeps_existing_prompt_policy(self):
        self.env['SHELL'] = shutil.which('zsh')
        (self.base/'.zshrc').write_text(r"PS1=$'%{\e]133;A;redraw=0\a%}custom> %{\e]133;B\a%}'" + "\n")
        self.start()
        term = Terminal(self.env)
        self.addCleanup(term.detach)
        for _ in range(2):
            prompt = term.until(b'\x1b]7501;state=idle:app=zsh\x07')
            self.assertIn(b'\x1b]133;A;redraw=0\x07custom> \x1b]133;B\x07', prompt)
            self.assertEqual(prompt.count(b'\x1b]133;'), 2)
            term.send(b'true')

    @unittest.skipUnless(shutil.which("zsh"), "Zsh required for saved-host integration")
    def test_zsh_reports_only_its_own_state_on_attach_and_resume(self):
        # A command named codex must report its own state, just like any other program.
        self.env['SHELL']=shutil.which('zsh')
        (self.base/'.zshrc').write_text("PROMPT='READY> '\ncodex() { cat; }\n")
        self.start()
        status=b'\x1b]7501;state=idle:app=zsh'
        first=Terminal(self.env)
        try:
            first.until(status)
        finally:
            first.detach()
        resumed=Terminal(self.env,op='resume')
        try:
            resumed.until(status)
            resumed.send(b'codex')
            resumed.until(b'\x1b]7501;state=clear')
        finally:
            resumed.detach()

    def test_replay_current_input_modes_and_disable_transitions(self):
        self.start()
        self.assertEqual(self.command("modes-status").returncode,0)
        # Mirror a browser using SGR pixels, its grid fallback and a return to
        # the shell. The source is idle during every join, without repainting.
        stages=[
            (b'\x1b[?1049h\x1b[?1003h\x1b[?1006h\x1b[?1016h'
             b'\x1b[?1004h\x1b[?1h\x1b[?2004h\x1b[?2048h'
             b'\x1b[?1016$p\x1b[16t\x1b[6n\x1b]52;c;cHJpdmF0ZQ==\x07',
             [1049,1,1003,1004,1006,1016,2004,2048]),
            (b'\x1b[?1016l\x1b[?1006h\x1b[?1003l\x1b[?1002h',
             [1049,1,1002,1004,1006,2004,2048]),
            (b'\x1b[?1002l\x1b[?1006l\x1b[?1000h\x1b[?1005h',
             [1049,1,1000,1004,1005,2004,2048]),
            (b'\x1b[?1000l\x1b[?1005l\x1b[?1004l\x1b[?2048l\x1b[?2004l\x1b[?1l\x1b[?1049l',
             []),
            (b'\x1b[?1049h\x1b[?9h\x1b[?1015h',[1049,9,1015]),
            (b'\x1bc',[]),
        ]
        status=b'\x1b]7501;state=working:app=editor\x1b\\'
        stages.extend([
            (b'\x1b[?5522h'+status+b'\x1b]7501;state=clear:id=q\x07',[5522]),
            (b'\x1b[?5522l\x1b]7501;state=clear\x07',[]),
            (status+b'\x1b]133;A\x07',[]),
        ])
        data=[seq+b'\x1b[?25lSTAGE-'+str(i).encode()+b'!' for i,(seq,_) in enumerate(stages)]
        (self.base/'modes.py').write_text(
            'import os, tty\ntty.setraw(0)\nfor step in '+repr(data)+':\n'
            '    os.write(1,step)\n    os.read(0,1)\n')
        term=Terminal(self.env)
        try:
            term.until(b'READY> ')
            term.send(b'python3 -I modes.py')
            for index,(_,expected) in enumerate(stages):
                marker=f'STAGE-{index}!'.encode()
                term.until(marker)
                if index==0:
                    # A classic client receives mouse state, but cannot safely
                    # suppress the automatic response to an in-band size report.
                    plain=Terminal(self.env,op='resume')
                    try:
                        first=plain.until(b'\x1b[?25l')
                        self.assertIn(b'\x1b[?1016h',first)
                        self.assertNotIn(b'\x1b[?2048h',first)
                    finally: plain.detach()
                term.detach()
                term=None
                wait_for(lambda:self.metadata()[SESSION]['clients']==0)
                term=Terminal({**self.env,'PAWSSH_VIEWPORT':'1'},op='resume')
                frame=term.until(b'\x1b[?25l')
                self.assertTrue(frame.startswith(b'\x1b]777;PawSSH;size;80;24;1\x07'))
                self.assertIn(marker,frame)
                modes=[int(v) for v in re.findall(rb'\x1b\[\?(\d+)h',frame)]
                self.assertEqual(modes,expected)
                self.assertEqual(status in frame, 5522 in expected)
                self.assertNotIn(b'\x1b]5522;',frame)
                for control in (b'\x1b[?1016$p',b'\x1b[16t',b'\x1b[6n',b'\x1b]52;',b'cHJpdmF0ZQ=='):
                    self.assertNotIn(control,frame)
                os.write(term.master,b'n')
        finally:
            if term: term.detach()

    def test_replay_cursor_after_edits_clear_and_screen_switch(self):
        # Each phase waits for a keystroke from the newly attached PTY.
        # Insert four cells between ab and YZ, then fill them with two CJK
        # characters. The cursor belongs before Y, not after the last row.
        frames = [
            ('ERASED_TOP\x1b[7;8HERASED_BELOW\x1b[2J\x1b[H'
             'HEADER\r\nabYZ\r\nFOOTER\x1b[2;3H\x1b[4@中文\x1b[6 q\x1b[?25l',
             (2, 7, 6, False), False, ['HEADER', 'ab中文YZ', 'FOOTER']),
            ('!\x1b[4 q\x1b[?25h',
             (2, 8, 4, True), False, ['HEADER', 'ab中文!Z', 'FOOTER']),
            ('\x1b[?1049h\x1b[HALTERNATE\r\n你abc\x1b[6 q\x1b[?25h',
             (2, 6, 6, True), True, ['ALTERNATE', '你abc']),
            ('\x1b[?1049l\x1b[2 q\x1b[?25h',
             (2, 8, 2, True), False, ['HEADER', 'ab中文!Z', 'FOOTER']),
        ]
        script = self.base/'screen'
        script.write_text('''#!/usr/bin/env python3
import os, tty
tty.setraw(0)
for frame in %r:
    os.write(1, frame)
    os.read(0, 1)
''' % [frame.encode() for frame, *_ in frames])
        script.chmod(0o700)
        self.env['SHELL'] = str(script)
        self.start()
        term = Terminal(self.env)
        try:
            for index, (_, cursor, alternate, lines) in enumerate(frames):
                with self.subTest(cursor=cursor, alternate=alternate):
                    if index:
                        term.send(b'')
                    marker = b'\x1b[?25h' if cursor[3] else b'\x1b[?25l'
                    term.until(marker)
                    term.detach()
                    term = None
                    wait_for(lambda: self.sessions()[SESSION[:8]][1] == 'detached')
                    term = Terminal(self.env, op='resume')
                    text = self.check_replay(term.until(marker), {}, cursor=cursor,
                                             alternate=alternate)
                    self.assertNotIn('ERASED_', text)
                    rows = text.rstrip(' \r\n').split('\r\n')
                    self.assertEqual([line.rstrip(' ') for line in rows], lines)
        finally:
            if term is not None:
                term.detach()

    def test_persistence_and_replay(self):
        self.start()
        term = Terminal(self.env)
        try:
            term.until(b'READY> ')
            self.assertFalse(termios.tcgetattr(term.slave)[3] & termios.ICANON)
            term.send(b'stty -echo')
            term.until(b'READY> ')
            term.send(b'cd location; x=alive; echo PID=$$')
            pid = re.search(rb'PID=(\d+)',term.until(b'READY> '))[1]
            other = Terminal(self.env)
            try:
                self.assertEqual(other.p.wait(timeout=2),2)
            finally:
                other.detach()
            script = self.base/'history.py'
            script.write_text(r'''import os,time
time.sleep(.2)
os.write(1,b'line contents\n'*10000)
os.write(1,b'\x1b]52;c;private\x07\x1b[6n\x1b_Ga=T;'+b'Z'*600000+b'\x1b\\')
os.write(1,b'::TRZSZ:TRANSFER:R:1.2.1:1234567890111:0\n#DATA:hidden\n')
os.write(1,b'\x1b[32m'+'离线输出'.encode()+b'\x1b[m\n')
open('done','w').close()
''')
            term.send(b'python3 -I ../history.py')
            time.sleep(.05)
        finally:
            term.detach(True)
        wait_for(lambda: (self.base/'location/done').exists())
        for i in range(3):
            term = Terminal(self.env)
            try:
                output=term.until(b'\x1b[?25h')
                text = self.check_replay(output, {'离线输出': (False, 2, None)})
                self.assertLessEqual(len(output),32768+4096)
                for token in ('::TRZSZ:', '#DATA:', 'private', 'ZZZZ'):
                    self.assertNotIn(token,text,f'control/data leaked into replay: {token!r}')
                term.send(b'echo $x-$$-$PWD')
                # The prompt may redraw on SIGWINCH, even before echo runs.
                term.until(b'alive-'+pid+b'-'+str(self.base/'location').encode())
            finally:
                term.detach(i==1)
        self.assertEqual(self.command('end',SESSION).returncode,0)
        wait_for(lambda: not Path('/proc/'+pid.decode()).exists())
        self.assertEqual(self.command('end',SESSION).returncode,0)

    def test_foreground_resize_and_end(self):
        self.start()
        script=self.base/'winch.py'
        script.write_text('''import os, fcntl,termios,struct,signal
def size(*args):
    raw=fcntl.ioctl(0,termios.TIOCGWINSZ,bytes(8))
    print("geometry",*struct.unpack('HHHH',raw),flush=True)
signal.signal(signal.SIGWINCH,size)
print("jobpid",os.getpid())
size()
input()
''')
        term=Terminal(self.env)
        try:
            term.until(b'READY> ')
            term.send(b'python3 -I winch.py')
            data=term.until(b'geometry 24 80 960 480')
            job=re.search(rb'jobpid (\d+)',data)[1].decode()
            term.set_size((35,112,1024,780))
            term.until(b'geometry 35 112 1024 780')
        finally:
            term.detach()
        term=Terminal(self.env, geometry=(35,112,1024,780))
        try:
            geom=b'geometry 35 112 1024 780'
            data=term.until(geom)
            if data.count(geom)<2:
                term.until(geom)
            self.assertEqual(self.command('end',SESSION).returncode,0)
            self.assertEqual(term.p.wait(timeout=2),0)
        finally:
            term.detach()
        wait_for(lambda:not Path('/proc/'+job).exists())
        self.assertEqual(self.command('status').returncode,0)

    def test_independent_tabs_and_normal_exit(self):
        self.start()
        one=Terminal(self.env)
        two=Terminal(self.env,'f'*32)
        try:
            for term in (one,two):
                term.until(b'READY> ')
                term.send(b'stty -echo')
                term.until(b'READY> ')
            one.send(b'echo scoped-$$; exit')
            out=one.until(b'scoped-')
            self.assertEqual(one.p.wait(timeout=2),0)
            two.send(b'echo other-$$-$TERM-$SSH_TTY')
            result=two.until(b'READY> ')
            expected = self.base/'.terminfo/x/xterm-pico'
            self.assertIn(b'xterm-pico-/dev/pts/' if expected.exists() else b'xterm-256color-/dev/pts/',result)
            self.assertNotIn(b'scoped-',result)
            self.assertNotIn(b'other-',out)
            two.send(b'exit')
            self.assertEqual(two.p.wait(timeout=2),0)
        finally:
            one.detach()
            two.detach()
        children=Path('/proc')/str(self.p.pid)/'task'/str(self.p.pid)/'children'
        if children.exists():
            wait_for(lambda:not children.read_text().strip())


if __name__ == '__main__':
    unittest.main(verbosity=2)
