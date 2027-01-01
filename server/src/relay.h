#ifndef RELAY_INTERNAL_H
#define RELAY_INTERNAL_H
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#else
#define _GNU_SOURCE
#endif
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <ghostty/vt.h>
#include <poll.h>
#ifdef __APPLE__
#include <util.h>
#else
#include <pty.h>
#endif
#include <pwd.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/resource.h>
#ifdef __linux__
#include <sys/prctl.h>
#include <sys/epoll.h>
#endif
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { SLOTS=24, PEERS=48, IDLEN=32, PREFIX=8, BLOCK=16384, KEEP=32768, LINE=4096,
       ORIGIN_HEX=128, LIST_SIZE=(SLOTS+1)*896, DETACHED=3, MAX_CLIENTS=16,
       OUTPUT=256*1024, VIEW_NOTICE=64, DRAINING=-2,
       PTY_READ=4096,
       SECRET_MAX=4096, PREPARE_TTL=60000 };

/* Only these three public fields follow the winsize in a J request.
 * No remote command, environment, key material or password is accepted. */
struct destination { char host[256], port[6], user[256]; };

/* A ticket is consumed by precisely one matching SSH child. Password storage
 * is anonymous, locked and excluded from fork, core dumps and the PTY mirror. */
enum { PREPARE_HEADER=1+IDLEN+sizeof(struct destination) };
struct ticket {
    char id[IDLEN];
    struct destination to;
    unsigned char *secret;
    size_t len;
    long long expires;
    pid_t ssh;
    int executable;
};

/* Keep only printable text, CRLF and complete, numeric SGR sequences. Never
 * replay terminal queries, clipboard commands, image payloads or file transfers. */
enum { SGR_MAX=128, CARRY_MAX=512 };
struct history {
    char ring[KEEP], line[LINE+1];
    char csi[SGR_MAX], carry[CARRY_MAX];
    unsigned csi_len, carry_len;
    unsigned off, used, len, skip, utf;
    bool overflow, formatted;
};
enum { TEXT, ESC, CSI, STRING, ST, INTERMEDIATE };

/* A peer owns its output, including snapshots. A lagging display can be
 * resynchronized without blocking other readers or losing PTY input. */
struct peer {
    int fd,slot;
    long long deadline;
    struct winsize size;
    uint64_t focus;
    unsigned head, queued;
    bool behind, viewport, group_resize;
    bool skip_tail, pending_view;
#ifdef PICO_LOCAL
    /* Stream requests can span multiple poll cycles. */
    unsigned received;
#endif
};
struct session {
    char origin[ORIGIN_HEX+1];
    char id[IDLEN];
    pid_t pid;
    int fd, owner;
    bool exited;
    long long terminate;
    time_t activity;
    struct destination to;
#ifndef PICO_LOCAL
    char master[sizeof(((struct sockaddr_un *)0)->sun_path)];
#endif
    GhosttyTerminal vt;
    GhosttyFormatter formatter;
    GhosttyRenderState render;
    char program[160]; // Canonical root status only, never raw PTY bytes.
    struct history history;
    struct winsize size;
    unsigned char in[BLOCK];
    unsigned inlen;
};

#endif
