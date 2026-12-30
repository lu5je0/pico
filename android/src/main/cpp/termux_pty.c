// PIE launched by Termux RUN_COMMAND, with one-use credentials on stdin.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pty.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t stopping, exited;

static void interrupted(int sig) {
    if (sig == SIGCHLD) exited = 1;
    else stopping = 1;
}

static int64_t millis(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

static int ready(int fd, short events, int64_t deadline) {
    struct pollfd p = {fd, events, 0};
    while (!stopping) {
        int64_t left = deadline - millis();
        if (left <= 0) break;
        int result = poll(&p, 1, (int)left);
        if (result > 0) return 1;
        if (!result || errno != EINTR) break;
    }
    return 0;
}

static int exchange(int fd, unsigned char *buf, size_t len, int writing) {
    int64_t deadline = millis() + 3000;
    while (len && ready(fd, writing ? POLLOUT : POLLIN, deadline)) {
        ssize_t n = writing ? write(fd, buf, len) : read(fd, buf, len);
        if (n < 0 && (errno == EINTR || errno == EAGAIN)) continue;
        if (n <= 0) return 0;
        buf += n;
        len -= (size_t)n;
    }
    return !len;
}

static int app_user(const char *prefix) {
    uid_t uid = getuid();
    if (!uid || uid != geteuid() || !prefix || prefix[0] != '/') return 0;
#ifdef __ANDROID__
    unsigned app = uid % 100000;
    if (app < 10000 || app > 19999) return 0;
    char expected[128];
    snprintf(expected, sizeof(expected), "/data/user/%u/com.termux/files/usr", uid / 100000);
    if (strcmp(prefix, "/data/data/com.termux/files/usr") && strcmp(prefix, expected)) return 0;
#endif
    struct stat st;
    return stat(prefix, &st) == 0 && S_ISDIR(st.st_mode) && st.st_uid == uid;
}

static int authenticate(int sock, int port) {
    unsigned char secret[192] = {0};
    int ok = 0, value = 1;
    struct sockaddr_in addr = {.sin_family = AF_INET, .sin_port = htons((uint16_t)port),
                               .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    socklen_t size = sizeof(value);
    if (!exchange(STDIN_FILENO, secret, 128, 0)) goto done;
    for (int i = 0; i < 128; ++i) {
        unsigned c = secret[i];
        if (!(c >= '0' && c <= '9') && !(c >= 'a' && c <= 'f') && !(c >= 'A' && c <= 'F')) goto done;
    }
    if (setsockopt(sock, IPPROTO_TCP, TCP_NODELAY, &value, sizeof(value)) < 0) goto done;
    if (connect(sock, (struct sockaddr *)&addr, sizeof(addr)) < 0 &&
        (errno != EINPROGRESS || !ready(sock, POLLOUT, millis() + 3000) ||
         getsockopt(sock, SOL_SOCKET, SO_ERROR, &value, &size) < 0 || value)) goto done;
    if (!exchange(sock, secret, 64, 1) || !exchange(sock, secret + 128, 64, 0)) goto done;
    unsigned mismatch = 0;
    for (int i = 0; i < 64; ++i) mismatch |= secret[64+i] ^ secret[128+i];
    ok = !mismatch;
done:
    for (size_t i = 0; i < sizeof(secret); ++i) ((volatile unsigned char *)secret)[i] = 0;
    return ok;
}

static uint16_t u16(const unsigned char *p) {
    return (uint16_t)((p[0] << 8) | p[1]);
}

static int dimensions(const unsigned char *frame, struct winsize *ws) {
    ws->ws_col = u16(frame + 1);
    ws->ws_row = u16(frame + 3);
    ws->ws_xpixel = u16(frame + 5);
    ws->ws_ypixel = u16(frame + 7);
    return frame[0] == 'R' && ws->ws_col && ws->ws_row;
}

static void shell(const char *prefix) {
    char path[PATH_MAX];
    if (!isatty(0) || !isatty(1) || !isatty(2) ||
        setenv("TERM", "xterm-256color", 1) || setenv("COLORTERM", "truecolor", 1)) return;
    unsetenv("LINES");
    unsetenv("COLUMNS");
    if (snprintf(path, sizeof(path), "%s/bin/login", prefix) >= (int)sizeof(path)) return;
    execl(path, "login", (char *)NULL);
    const char *configured = getenv("SHELL");
    const char *choices[] = {"bash", "zsh", "fish", "sh", "dash", "mksh", "ksh", "tcsh", "nu"};
    for (size_t i = 0; configured && i < sizeof(choices) / sizeof(*choices); ++i) {
        snprintf(path, sizeof(path), "%s/bin/%s", prefix, choices[i]);
        if (!strcmp(path, configured)) execl(path, choices[i], "-l", (char *)NULL);
    }
    snprintf(path, sizeof(path), "%s/bin/bash", prefix);
    execl(path, "bash", "-l", (char *)NULL);
}

// A full PTY must not block draining shell output, nor may a full socket
// prevent delivering input. Both directions have bounded, separate buffers.
static int bridge(int sock, int tty) {
    unsigned char frame[3 + UINT16_MAX], output[32768];
    size_t have = 0, need = 1, pos = 3, sent = 0, end = 0;
    int64_t draining = 0;
    while (!stopping) {
        if (exited && !draining) draining = millis() + 3000;
        if (draining && millis() >= draining) break;
        int writing = have == need;
        struct pollfd fds[2] = {
            {sock, POLLRDHUP | (writing || exited ? 0 : POLLIN) | (sent < end ? POLLOUT : 0), 0},
            {tty, (sent == end ? POLLIN : 0) | (writing && !exited ? POLLOUT : 0), 0}
        };
        if (!fds[1].events) fds[1].fd = -1;
        int rc = poll(fds, 2, exited ? 50 : 500);
        if (rc < 0 && errno == EINTR) continue;
        if (rc < 0 || (fds[0].revents & (POLLERR | POLLHUP | POLLRDHUP | POLLNVAL))) break;
        if (!rc && exited && sent == end) return 0;
        if (fds[0].revents & POLLOUT) {
            ssize_t n = write(sock, output + sent, end - sent);
            if (n > 0) sent += (size_t)n;
            else if (!n || (errno != EINTR && errno != EAGAIN)) break;
        }
        if ((fds[1].revents & (POLLIN | POLLHUP | POLLERR)) && sent == end) {
            ssize_t n = read(tty, output, sizeof(output));
            if (n > 0) { sent = 0; end = (size_t)n; }
            else if (!n || errno == EIO) return 0;
            else if (errno != EINTR && errno != EAGAIN) break;
        }
        if (fds[1].revents & POLLHUP) exited = 1;
        if (exited) continue;
        if (fds[1].revents & POLLOUT) {
            ssize_t n = write(tty, frame + pos, need - pos);
            if (n > 0) pos += (size_t)n;
            else if (!n || (errno != EINTR && errno != EAGAIN)) break;
            if (pos == need) { have = 0; need = 1; pos = 3; }
        }
        if (fds[0].revents & POLLIN) {
            ssize_t n = read(sock, frame + have, need - have);
            if (n < 0 && (errno == EINTR || errno == EAGAIN)) continue;
            if (n <= 0) break;
            have += (size_t)n;
            if (have != need) continue;
            if (need == 1) {
                if (frame[0] == 'D') need = 3;
                else if (frame[0] == 'R') need = 9;
                else break;
            } else if (need == 3) {
                if (!u16(frame + 1)) break;
                need = 3 + u16(frame + 1);
            } else if (frame[0] == 'R') {
                struct winsize ws;
                if (!dimensions(frame, &ws) || ioctl(tty, TIOCSWINSZ, &ws) < 0) break;
                have = 0;
                need = 1;
            }
        }
    }
    return 1;
}

static void reap(pid_t pid) {
    // Closing the master hangs up the foreground job. Also signal the shell
    // group and bound teardown if it traps or ignores the hangup.
    kill(-pid, SIGHUP);
    for (int i = 0; i < 30; ++i) {
        pid_t r = waitpid(pid, NULL, WNOHANG);
        if (r == pid || (r < 0 && errno == ECHILD)) return;
        usleep(10000);
    }
    kill(-pid, SIGKILL);
    kill(pid, SIGKILL);
    while (waitpid(pid, NULL, 0) < 0 && errno == EINTR) {}
}

// Independent authenticated stream, no bytes are interpreted by the shell.
// A batch is private until the client commits with an empty name.
static int get_chunk(int sock,unsigned char *buf,unsigned limit) {
    unsigned char header[2];
    if (!exchange(sock,header,2,0)) return -1;
    unsigned n=header[0]*256u+header[1];
    if (n>limit || !exchange(sock,buf,n,0)) return -1;
    return (int)n;
}

static int receive_files(int sock,const char *prefix) {
    char path[PATH_MAX];
    if (snprintf(path,sizeof(path),"%s/tmp/pico-XXXXXX",prefix)>=(int)sizeof(path) ||
        !mkdtemp(path)) return 1;
    int dir=open(path,O_DIRECTORY|O_RDONLY|O_CLOEXEC|O_NOFOLLOW);
    unsigned char buf[32768], names[64][256], ack='K';
    size_t len=strlen(path);
    unsigned char header[2]={(unsigned char)(len>>8),(unsigned char)len};
    unsigned count=0;
    int file=-1;
    if (dir<0 || !exchange(sock,header,2,1) || !exchange(sock,(unsigned char *)path,len,1)) goto fail;
    for (;;) {
        int n=get_chunk(sock,buf,255);
        if (n<0) goto fail;
        if (n==0) {
            if (!count || !exchange(sock,&ack,1,1)) goto fail;
            close(dir);
            return 0;
        }
        if (count>=64 || memchr(buf,0,n) || memchr(buf,'/',n)) goto fail;
        buf[n]=0;
        file=openat(dir,(char *)buf,O_WRONLY|O_CREAT|O_EXCL|O_NOFOLLOW|O_CLOEXEC,0600);
        if (file<0) goto fail;
        memcpy(names[count++],buf,n+1);
        while ((n=get_chunk(sock,buf,sizeof(buf)))>0)
            if (!exchange(file,buf,n,1)) goto fail;
        int status=close(file);
        file=-1;
        if (n<0 || status || !exchange(sock,&ack,1,1)) goto fail;
    }
fail:
    if (file>=0) close(file);
    while (count) unlinkat(dir,(char *)names[--count],0);
    if (dir>=0) close(dir);
    rmdir(path);
    return 1;
}

int main(int argc, char **argv) {
    const char *prefix = getenv("PREFIX");
    if (argc != 2 || !app_user(prefix) || !*argv[1] || strlen(argv[1]) > 5) return 1;
    int port = 0;
    for (const char *s = argv[1]; *s; ++s) {
        if (*s < '0' || *s > '9') return 1;
        port = port * 10 + (*s - '0');
    }
    if (!port || port > 65535) return 1;
    struct sigaction act = {.sa_handler = interrupted, .sa_flags = SA_NOCLDSTOP};
    sigemptyset(&act.sa_mask);
    sigaction(SIGCHLD, &act, NULL);
    sigaction(SIGINT, &act, NULL);
    sigaction(SIGHUP, &act, NULL);
    sigaction(SIGTERM, &act, NULL);
    signal(SIGPIPE, SIG_IGN);

    int sock = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    unsigned char first[9];
    struct winsize ws;
    if (sock < 0 || !authenticate(sock, port) || !exchange(sock, first, sizeof(first), 0)) return 1;
    if (first[0]=='P') return receive_files(sock,prefix);
    if (!dimensions(first, &ws)) return 1;

    int status[2], tty;
    if (pipe2(status, O_CLOEXEC)) return 1;
    pid_t parent = getpid();
    pid_t pid = forkpty(&tty, NULL, NULL, &ws);
    if (pid < 0) return 1;
    if (pid == 0) {
        close(sock);
        close(status[0]);
        signal(SIGPIPE, SIG_DFL);
        signal(SIGINT, SIG_DFL);
        signal(SIGHUP, SIG_DFL);
        signal(SIGTERM, SIG_DFL);
        signal(SIGCHLD, SIG_DFL);
        prctl(PR_SET_PDEATHSIG, SIGHUP);
        if (getppid() == parent) shell(prefix);
        ssize_t ignored = write(status[1], "E", 1);
        (void)ignored;
        _exit(127);
    }
    close(status[1]);
    int result = 1;
    unsigned char ack = 'K', error;
    if (ready(status[0], POLLIN, millis() + 3000) && read(status[0], &error, 1) == 0 &&
        fcntl(tty, F_SETFL, O_NONBLOCK) == 0 && exchange(sock, &ack, 1, 1)) {
        result = bridge(sock, tty);
    }
    close(status[0]);
    close(sock);
    close(tty);
    reap(pid);
    return result;
}
