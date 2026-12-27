"""Run the native Relay SSH helper in a private temporary runtime and real PTYs."""
import fcntl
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

ROOT = Path(__file__).resolve().parents[1]
SERVER = ROOT/'assets/relay'/('relay-server-' + platform.machine())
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
        self.assertEqual(self.command('version').stdout, b'relay-server 1.2.1\n')
        help_text=self.command('--help')
        self.assertEqual(help_text.returncode,0)
        for token in (b'list',b'stop --all',b'resume',b'jump ID HOST PORT USER'):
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

    def test_jump_persistent_ssh(self):
        # The fake gateway client reports argv and terminal state; it makes no network connection.
        ssh = self.base/'ssh'
        ssh.write_text('''#!/usr/bin/env python3
import os,signal,sys,termios,tty
assert 'SSH_AUTH_SOCK' not in os.environ
assert os.environ['SSH_ASKPASS_REQUIRE']=='never'
assert all(os.isatty(i) for i in (0,1,2))
print('ARGV='+'|'.join(sys.argv[1:]),flush=True)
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
        term=Terminal(self.env,op='jump',args=target)
        try:
            out=term.until(b'Password: ')
            self.assertIn(b'ARGV=-tt|-oStrictHostKeyChecking=ask|-oForwardAgent=no|'
                          b'-oClearAllForwardings=yes|-oServerAliveInterval=30|-p|2222|-l|'
                          b'foo_bar-1.test|--|2001:db8::5',out)
            self.assertIn(b'GEOMETRY 24 80',out)
            pid=self.sessions()[SESSION[:8]][0]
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
                    self.assertIn(b'restart relay-ssh.service',term.until(b'restart relay-ssh.service'))
                    self.assertEqual(term.p.wait(timeout=2),1)
            finally:term.detach()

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
                self.assertEqual(other.p.wait(timeout=2),2)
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
            self.assertIn(b'xterm-256color-/dev/pts/',result)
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
