/* Relay SSH PTY host, Linux only. SOCK_SEQPACKET frames consist of a command
 * byte, a 32-byte lowercase hex session id for A/R/E/J, and native winsize for A/R/J/W.
 * R resumes an existing session only. A creates a session if absent.
 * J appends a fixed-size destination and only creates new SSH sessions.
 * After 'K' the server sends terminal output; client packets are D+bytes or W.
 * I lists sessions, T+prefix stops a unique match, X stops all sessions.
 * The server does not execute command strings supplied over the socket. */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pty.h>
#include <pwd.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { SLOTS=24, PEERS=48, IDLEN=32, PREFIX=8, BLOCK=16384, KEEP=32768, LINE=4096,
       LIST_SIZE=(SLOTS+1)*80, DETACHED=3 };
static volatile sig_atomic_t stopping, resized;
static struct sockaddr_un addr = { .sun_family = AF_UNIX };
static void stop(int sig) { (void)sig; stopping=1; }
static void winch(int sig) { (void)sig; resized=1; }
static void on(int sig, void (*fn)(int)) {
    struct sigaction sa={.sa_handler=fn};
    sigemptyset(&sa.sa_mask);
    sigaction(sig,&sa,NULL);
}
static long long now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC,&ts);
    return ts.tv_sec*1000LL+ts.tv_nsec/1000000;
}
static bool valid_prefix(const char *id,size_t len) {
    if (len<PREFIX || len>IDLEN) return false;
    for (size_t i=0;i<len;i++)
        if (!((id[i]>='0' && id[i]<='9') || (id[i]>='a' && id[i]<='f'))) return false;
    return true;
}
/* Only these three public fields follow the winsize in a J request.
 * No remote command, environment, key material or password is accepted. */
struct destination { char host[256], port[6], user[256]; };
static bool valid_name(const char *value,size_t capacity,bool host) {
    if (!*value || *value=='-') return false;
    for (size_t i=0;i<capacity;i++) {
        unsigned char c=value[i];
        if (!c) return true;
        if ((c>='a' && c<='z') || (c>='A' && c<='Z') || (c>='0' && c<='9') ||
            c=='.' || c=='_' || c=='-' || (host && c==':')) continue;
        return false;
    }
    return false;
}
static bool valid_destination(const struct destination *to) {
    if (!valid_name(to->host,sizeof(to->host),true) ||
        !valid_name(to->user,sizeof(to->user),false)) return false;
    unsigned port=0;
    for (size_t i=0;i<sizeof(to->port);i++) {
        char c=to->port[i];
        if (!c) return port>0 && port<=65535;
        if (c<'0' || c>'9') return false;
        port=port*10+(unsigned)(c-'0');
    }
    return false;
}
static bool destination_args(struct destination *to,const char *host,const char *port,const char *user) {
    size_t h=strlen(host),p=strlen(port),u=strlen(user);
    bool bracketed=h>=2 && host[0]=='[' && host[h-1]==']';
    if (bracketed) { host++; h-=2; }
    if (h>=sizeof(to->host) || p>=sizeof(to->port) || u>=sizeof(to->user)) return false;
    memcpy(to->host,host,h); to->host[h]=0;
    memcpy(to->port,port,p+1);
    memcpy(to->user,user,u+1);
    struct in6_addr ip;
    return valid_destination(to) && (!bracketed || inet_pton(AF_INET6,to->host,&ip)==1);
}
static bool same_user(int fd) {
    struct ucred cr;
    socklen_t len=sizeof(cr);
    return !getsockopt(fd,SOL_SOCKET,SO_PEERCRED,&cr,&len) && len==sizeof(cr) && cr.uid==getuid();
}
static bool private_dir(const char *path) {
    struct stat st;
    return !lstat(path,&st) && S_ISDIR(st.st_mode) && st.st_uid==getuid() && (st.st_mode&0777)==0700;
}
static int runtime(bool serving) {
    char fallback[64], sub[sizeof(addr.sun_path)];
    const char *base=getenv("XDG_RUNTIME_DIR");
    if (!base || !*base) {
        snprintf(fallback,sizeof(fallback),"/run/user/%lu",(unsigned long)getuid());
        base=fallback;
    }
    if (*base!='/' || !private_dir(base) ||
        snprintf(sub,sizeof(sub),"%s/relay-ssh",base)>=(int)sizeof(sub) ||
        snprintf(addr.sun_path,sizeof(addr.sun_path),"%s/server.sock",sub)>=(int)sizeof(addr.sun_path))
        return -1;
    if (serving && mkdir(sub,0700) && errno!=EEXIST) return -1;
    if (!private_dir(sub)) return -1;
    int dir=open(sub,O_DIRECTORY|O_RDONLY|O_CLOEXEC|O_NOFOLLOW);
    if (dir<0) return -1;
    struct stat st;
    if (serving && flock(dir,LOCK_EX|LOCK_NB)) goto bad;
    if (!lstat(addr.sun_path,&st)) {
        if (!S_ISSOCK(st.st_mode) || st.st_uid!=getuid() || (st.st_mode&0777)!=0600) goto bad;
        if (serving && unlink(addr.sun_path)) goto bad;
    } else if (!serving || errno!=ENOENT) goto bad;
    return dir;
bad:
    close(dir); return -1;
}

/* Replay is text, not a recording of executable terminal controls. Consume
 * control strings even across reads and discard transfer frames and long lines. */
struct history {
    char ring[KEEP], line[LINE+1];
    unsigned off, used, len, skip, utf;
    bool overflow;
};
enum { TEXT, ESC, CSI, STRING, ST, INTERMEDIATE };
static bool replayable(struct history *h) {
    h->line[h->len]=0;
    const char *bad[]={"::TRZSZ:", "#DATA:", "#MD5:", "#CFG:", "#NAME:", "#NUM:", "#SUCC:",
        "#SIZE:", "#ACT:", "#FAIL:", "#fail:", "#EXIT:", NULL};
    if (h->overflow || h->skip==STRING || h->skip==ST) return false;
    for (int i=0;bad[i];i++) if (strstr(h->line,bad[i])) return false;
    return true;
}
static void save_line(struct history *h) {
    if (replayable(h)) {
        unsigned need=h->len+2;
        while (h->used+need>KEEP) {
            char c;
            do {
                c=h->ring[h->off]; h->off=(h->off+1)%KEEP; h->used--;
            } while (h->used && c!='\n');
        }
        for (unsigned i=0;i<need;i++)
            h->ring[(h->off+h->used++)%KEEP]=i<h->len?h->line[i]:(i==h->len?'\r':'\n');
    }
    h->len=0; h->overflow=false;
}
static void remember(struct history *h,const unsigned char *data,size_t n) {
    for (size_t i=0;i<n;i++) {
        unsigned char c=data[i];
        if (h->skip==STRING || h->skip==ST) {
            if (c==7 || c==24 || c==26 || (h->skip==ST && c=='\\')) h->skip=TEXT;
            else h->skip=c==27?ST:STRING;
            continue;
        }
        if (!h->utf && c==0x9b) { h->skip=CSI; continue; }
        if (!h->utf && (c==0x90 || (c>=0x9d && c<=0x9f))) { h->skip=STRING; continue; }
        if (c==27) { h->skip=ESC; h->utf=0; continue; }
        if (h->skip==ESC) {
            if (c=='[') h->skip=CSI;
            else if (c && strchr("]P^_X",c)) h->skip=STRING;
            else h->skip=(c>=32 && c<=47)?INTERMEDIATE:TEXT;
            continue;
        }
        if (h->skip) {
            if (c>=(h->skip==CSI?64:48) && c<=126) h->skip=TEXT;
            continue;
        }
        if (c=='\n') { h->utf=0; save_line(h); continue; }
        if (c=='\b') {
            while (h->len && ((unsigned char)h->line[--h->len]&192)==128) {}
            h->utf=0; continue;
        }
        if (c=='\t') c=' ';
        if (c<32 || c==127 || h->overflow) continue;
        if (h->len==LINE) { h->overflow=true; continue; }
        if (c>=128 && c<192) {
            if (!h->utf) continue;
            if (h->len && (unsigned char)h->line[h->len-1]==194 && c<160) {
                h->len--; h->utf=0; continue;
            }
            h->utf--;
        } else {
            if (c>=245 || c==192 || c==193) continue;
            h->utf=c>=240?3:c>=224?2:c>=194?1:0;
        }
        h->line[h->len++]=(char)c;
    }
}
struct peer { int fd,slot; long long deadline; };
struct session {
    char id[IDLEN];
    pid_t pid;
    int fd, peer;
    bool exited, jump;
    long long terminate;
    struct history history;
    unsigned char out[KEEP+LINE], in[BLOCK];
    unsigned outlen, inlen;
};
static struct peer peers[PEERS];
static struct session sessions[SLOTS];
static void replay(struct session *s) {
    struct history *h=&s->history;
    s->outlen=0;
    for (unsigned i=0;i<h->used;i++) s->out[s->outlen++]=h->ring[(h->off+i)%KEEP];
    if (!h->utf && replayable(h)) {
        memcpy(s->out+s->outlen,h->line,h->len);
        s->outlen+=h->len;
    }
}
static void detach(int p) {
    if (peers[p].slot>=0) {
        struct session *s=&sessions[peers[p].slot];
        s->peer=-1; s->outlen=0;
    }
    close(peers[p].fd);
    peers[p]=(struct peer){.fd=-1,.slot=-1};
}
static void close_session(struct session *s) {
    if (s->peer>=0) detach(s->peer);
    if (s->fd>=0) {
        pid_t fg=tcgetpgrp(s->fd);
        if (fg>1 && fg!=s->pid && getsid(fg)==s->pid) kill(-fg,SIGHUP);
        close(s->fd);
        s->fd=-1;
    }
    if (!s->exited) {
        kill(s->pid,SIGHUP);
        s->terminate=now()+1500;
    } else memset(s,0,sizeof(*s));
}
static void reap(void) {
    pid_t pid;
    while ((pid=waitpid(-1,NULL,WNOHANG))>0) {
        for (int i=0;i<SLOTS;i++) if (sessions[i].pid==pid) {
            struct session *s=&sessions[i];
            s->exited=true;
            if (s->fd<0) memset(s,0,sizeof(*s));
        }
    }
}
static void exec_child(struct destination *to) {
    const char *shell=getenv("SHELL"), *home=getenv("HOME");
    struct passwd pw,*found=NULL;
    char storage[16384],arg[256];
    if (!getpwuid_r(getuid(),&pw,storage,sizeof(storage),&found) && found) {
        if (!shell || *shell!='/') shell=pw.pw_shell;
        if (!home || *home!='/') home=pw.pw_dir;
    }
    if (home && *home=='/') { if (chdir(home)) _exit(126); }
    const char *tty=ttyname(0);
    if (tty) setenv("SSH_TTY",tty,1);
    /* The daemon's private socket mask is not a shell preference. */
    umask(0022);
    setenv("TERM","xterm-256color",1);
    setenv("COLORTERM","truecolor",1);
    unsetenv("LISTEN_PID"); unsetenv("LISTEN_FDS"); unsetenv("NOTIFY_SOCKET");
    on(SIGPIPE,SIG_DFL); on(SIGINT,SIG_DFL); on(SIGTERM,SIG_DFL); on(SIGHUP,SIG_DFL);
    if (to) {
        char *args[]={"ssh","-tt","-oStrictHostKeyChecking=ask","-oForwardAgent=no",
                      "-oClearAllForwardings=yes","-oServerAliveInterval=30",
                      "-p",to->port,"-l",to->user,"--",to->host,NULL};
        /* Only use identities on the gateway and prompt on the persistent PTY. */
        unsetenv("SSH_AUTH_SOCK");
        setenv("SSH_ASKPASS_REQUIRE","never",1);
        execvp(args[0],args);
        perror("Relay SSH: unable to start ssh on the gateway");
        _exit(127);
    }
    if (!shell || *shell!='/' || access(shell,X_OK)) shell="/bin/sh";
    if (setenv("SHELL",shell,1)) _exit(126);
    shell=getenv("SHELL");
    snprintf(arg,sizeof(arg),"-%s",strrchr(shell,'/')+1);
    execl(shell,arg,(char*)NULL);
    _exit(127);
}
static bool start_session(struct session *s,const char *id,struct winsize *ws,struct destination *to) {
    int master;
    pid_t pid=forkpty(&master,NULL,NULL,ws);
    if (!pid) exec_child(to);
    if (pid<0) return false;
    memset(s,0,sizeof(*s));
    memcpy(s->id,id,IDLEN);
    s->pid=pid; s->fd=master; s->peer=-1; s->jump=to!=NULL;
    if (fcntl(master,F_SETFD,FD_CLOEXEC) || fcntl(master,F_SETFL,O_NONBLOCK)) {
        close_session(s); return false;
    }
    return true;
}
static void resize_session(struct session *s,struct winsize *ws,bool redraw) {
    struct winsize old;
    bool same=!ioctl(s->fd,TIOCGWINSZ,&old) && !memcmp(&old,ws,sizeof(old));
    if (ioctl(s->fd,TIOCSWINSZ,ws)) return;
    if (same && redraw) {
        pid_t fg=tcgetpgrp(s->fd);
        if (fg>1 && getsid(fg)==s->pid) kill(-fg,SIGWINCH);
    }
}
static void reply(int p,char code) {
    if (send(peers[p].fd,&code,1,MSG_NOSIGNAL)!=1 || code!='K' || peers[p].slot<0)
        detach(p);
}
static bool active(const struct session *s) {
    return s->pid>0 && s->fd>=0;
}
/* Grow the displayed prefix only when two live sessions share it. The
 * daemon rechecks uniqueness at stop time, independently of this snapshot. */
static int short_id(const struct session *s) {
    int len=PREFIX;
    for (int i=0;i<SLOTS;i++) {
        const struct session *other=&sessions[i];
        if (s==other || !active(other)) continue;
        while (len<IDLEN && !memcmp(s->id,other->id,len)) len++;
    }
    return len;
}
static void list_sessions(int p) {
    char buf[LIST_SIZE]="KID\tPID\tSTATE\tROWS\tCOLS\n";
    size_t len=strlen(buf);
    for (int i=0;i<SLOTS;i++) {
        const struct session *s=&sessions[i];
        if (!active(s)) continue;
        struct winsize ws={0};
        ioctl(s->fd,TIOCGWINSZ,&ws);
        int n=snprintf(buf+len,sizeof(buf)-len,"%.*s\t%ld\t%s\t%u\t%u\n",
                       short_id(s),s->id,(long)s->pid,s->peer>=0?"attached":"detached",
                       (unsigned)ws.ws_row,(unsigned)ws.ws_col);
        if (n<0 || (size_t)n>=sizeof(buf)-len) { reply(p,'E'); return; }
        len+=(size_t)n;
    }
    send(peers[p].fd,buf,len,MSG_NOSIGNAL);
    detach(p);
}
static void stop_session(int p,const char *prefix,size_t len) {
    if (!valid_prefix(prefix,len)) { reply(p,'E'); return; }
    struct session *match=NULL;
    for (int i=0;i<SLOTS;i++) {
        struct session *s=&sessions[i];
        if (!active(s) || memcmp(prefix,s->id,len)) continue;
        if (match) { reply(p,'M'); return; }
        match=s;
    }
    if (!match) { reply(p,'N'); return; }
    close_session(match);
    reply(p,'K');
}
static void request(int p,const char *buf,ssize_t n) {
    if (n==1 && buf[0]=='S') { reply(p,'K'); return; }
    if (n==1 && buf[0]=='I') { list_sessions(p); return; }
    if (buf[0]=='T') { stop_session(p,buf+1,n-1); return; }
    if (n==1 && buf[0]=='X') {
        for (int i=0;i<SLOTS;i++) if (active(&sessions[i])) close_session(&sessions[i]);
        reply(p,'K'); return;
    }
    bool end=buf[0]=='E',resume=buf[0]=='R',jump=buf[0]=='J';
    struct destination to;
    size_t expected=1+IDLEN+(end ? 0 : sizeof(struct winsize))+(jump ? sizeof(to) : 0);
    if ((!end && !resume && !jump && buf[0]!='A') || (size_t)n!=expected ||
        !valid_prefix(buf+1,IDLEN)) { reply(p,'E'); return; }
    struct winsize ws={0};
    if (!end) memcpy(&ws,buf+1+IDLEN,sizeof(ws));
    if (jump) {
        memcpy(&to,buf+1+IDLEN+sizeof(ws),sizeof(to));
        if (!valid_destination(&to)) { reply(p,'E'); return; }
    }
    int match=-1,free_slot=-1;
    for (int i=0;i<SLOTS;i++) {
        if (!sessions[i].pid) free_slot=i;
        else if (!memcmp(sessions[i].id,buf+1,IDLEN)) match=i;
    }
    if (end) {
        if (match>=0 && sessions[match].fd>=0) close_session(&sessions[match]);
        reply(p,'K'); return;
    }
    if (resume && (match<0 || !active(&sessions[match]) || sessions[match].exited)) {
        reply(p,'N'); return;
    }
    if (match>=0) {
        struct session *s=&sessions[match];
        /* Never turn a jump into a local shell, or silently change its target.
         * Only R may resume an existing jump, without resending its destination. */
        if (jump || (s->jump && !resume)) { reply(p,'B'); return; }
        /* A just-disconnected peer may still have a pending POLLHUP in this round. */
        if (s->peer>=0) {
            char byte;
            if (!recv(peers[s->peer].fd,&byte,1,MSG_PEEK|MSG_DONTWAIT)) detach(s->peer);
        }
        if (s->fd<0 || s->peer>=0 || s->exited) { reply(p,'B'); return; }
        replay(s);
        resize_session(s,&ws,true);
    } else {
        match=free_slot;
        if (match<0) { reply(p,'L'); return; }
        if (!start_session(&sessions[match],buf+1,&ws,jump?&to:NULL)) { reply(p,'E'); return; }
    }
    peers[p].slot=match;
    sessions[match].peer=p;
    reply(p,'K');
}
static bool retry(void) { return errno==EAGAIN || errno==EINTR; }
static void peer_event(int p,short events) {
    int fd=peers[p].fd,i=peers[p].slot;
    struct session *s=i<0?NULL:&sessions[i];
    if (events&POLLIN) {
        char b[1+BLOCK];
        ssize_t n=recv(fd,b,sizeof(b),MSG_TRUNC);
        if (n<0 && retry()) return;
        if (n<=0 || n>(ssize_t)sizeof(b)) { detach(p); return; }
        if (!s) { request(p,b,n); return; }
        if (b[0]=='D' && n>1 && !s->inlen) {
            memcpy(s->in,b+1,n-1); s->inlen=(unsigned)n-1;
        } else if (b[0]=='W' && n==1+sizeof(struct winsize)) {
            struct winsize ws;
            memcpy(&ws,b+1,sizeof(ws)); resize_session(s,&ws,false);
        } else { detach(p); return; }
    } else if (events&(POLLERR|POLLHUP|POLLNVAL)) { detach(p); return; }
    if ((events&POLLOUT) && s && s->outlen) {
        size_t len=s->outlen>BLOCK?BLOCK:s->outlen;
        ssize_t n=send(fd,s->out,len,MSG_NOSIGNAL);
        if (n<0 && retry()) return;
        if (n!=(ssize_t)len) { detach(p); return; }
        s->outlen-=len; memmove(s->out,s->out+len,s->outlen);
    }
}
static void pty_event(struct session *s,short events) {
    if ((events&POLLOUT) && s->inlen) {
        ssize_t n=write(s->fd,s->in,s->inlen);
        if (n>0) {
            s->inlen-=(unsigned)n;
            memmove(s->in,s->in+n,s->inlen);
        } else if (n==0 || !retry()) { close_session(s); return; }
    }
    if (!s->outlen && (events&(POLLIN|POLLHUP|POLLERR|POLLNVAL))) {
        ssize_t n=read(s->fd,s->out,BLOCK);
        if (n>0) {
            remember(&s->history,s->out,n);
            if (s->peer>=0) s->outlen=(unsigned)n;
        } else if (n==0 || !retry()) close_session(s);
    }
}
static int serve(void) {
    int fd=socket(AF_UNIX,SOCK_SEQPACKET|SOCK_CLOEXEC|SOCK_NONBLOCK,0);
    if (fd<0 || bind(fd,(void*)&addr,sizeof(addr)) || chmod(addr.sun_path,0600) || listen(fd,PEERS)) return 1;
    on(SIGPIPE,SIG_IGN); on(SIGINT,stop); on(SIGTERM,stop); on(SIGHUP,stop);
    prctl(PR_SET_CHILD_SUBREAPER,1,0,0,0);
    for (int i=0;i<PEERS;i++) peers[i]=(struct peer){.fd=-1,.slot=-1};
    while (!stopping) {
        reap();
        struct pollfd fds[PEERS+SLOTS+1]={{fd,POLLIN,0}};
        long long ts=now();
        for (int p=0;p<PEERS;p++) {
            int slot=peers[p].slot;
            if (slot<0 && peers[p].fd>=0 && ts>peers[p].deadline) detach(p);
            short events=(slot<0 || !sessions[slot].inlen)?POLLIN:0;
            if (slot>=0 && sessions[slot].outlen) events|=POLLOUT;
            fds[1+p]=(struct pollfd){peers[p].fd,events,0};
        }
        for (int i=0;i<SLOTS;i++) {
            struct session *s=&sessions[i];
            if (s->pid && s->fd<0 && s->terminate && ts>=s->terminate) {
                kill(s->pid,SIGKILL); s->terminate=0;
            }
            short events=(s->outlen?0:POLLIN)|(s->inlen?POLLOUT:0);
            fds[1+PEERS+i]=(struct pollfd){s->pid && events?s->fd:-1,events,0};
        }
        if (poll(fds,1+PEERS+SLOTS,500)<0) { if (errno==EINTR) continue; break; }
        for (int p=0;p<PEERS;p++) {
            struct pollfd *ev=&fds[1+p];
            if (ev->revents && ev->fd==peers[p].fd) peer_event(p,ev->revents);
        }
        for (int i=0;i<SLOTS;i++) {
            struct pollfd *ev=&fds[1+PEERS+i];
            if (ev->revents && ev->fd==sessions[i].fd) pty_event(&sessions[i],ev->revents);
        }
        if (fds[0].revents&POLLIN) {
            int c=accept4(fd,NULL,NULL,SOCK_CLOEXEC|SOCK_NONBLOCK);
            if (c<0) continue;
            int p=0;
            while (p<PEERS && peers[p].fd>=0) p++;
            if (p==PEERS || !same_user(c)) close(c);
            else peers[p]=(struct peer){c,-1,now()+3000};
        }
    }
    close(fd); unlink(addr.sun_path);
    for (int i=0;i<SLOTS;i++) if (sessions[i].pid && sessions[i].fd>=0) close_session(&sessions[i]);
    return stopping?0:1;
}
static bool get_size(char *dest) {
    struct winsize ws;
    if (ioctl(STDIN_FILENO,TIOCGWINSZ,&ws)) return false;
    if (!ws.ws_row) ws.ws_row=24;
    if (!ws.ws_col) ws.ws_col=80;
    memcpy(dest,&ws,sizeof(ws));
    return true;
}
static int proxy(int sock) {
    char buf[BLOCK+1];
    for (;;) {
        /* Only a clean EOF on the server side means the session ended.
         * Losing the outer SSH terminal leaves the hosted PTY resumable. */
        if (stopping) return DETACHED;
        if (resized) {
            resized=0; buf[0]='W';
            if (get_size(buf+1) && send(sock,buf,1+sizeof(struct winsize),MSG_NOSIGNAL)<0) return 1;
        }
        struct pollfd fds[2]={{0,POLLIN,0},{sock,POLLIN,0}};
        int rc=poll(fds,2,500);
        if (rc<0) { if (errno==EINTR) continue; return 1; }
        if (fds[1].revents&POLLIN) {
            ssize_t n=recv(sock,buf,BLOCK,0);
            if (n<0 && errno==EINTR) continue;
            if (n<=0) return n==0?0:1;
            ssize_t off=0;
            while (off<n && !stopping) {
                ssize_t w=write(1,buf+off,n-off);
                if (w<0 && errno==EINTR) continue;
                if (w<=0) return DETACHED;
                off+=w;
            }
        } else if (fds[1].revents) return 1;
        if (fds[0].revents&POLLIN) {
            ssize_t n=read(0,buf+1,BLOCK);
            if (n<0 && errno==EINTR) continue;
            if (n<=0) return DETACHED;
            buf[0]='D';
            if (send(sock,buf,n+1,MSG_NOSIGNAL)!=n+1) return 1;
        } else if (fds[0].revents) return DETACHED;
    }
}
static int client(char op,const char *id,const struct destination *to) {
    int fd=socket(AF_UNIX,SOCK_SEQPACKET|SOCK_CLOEXEC,0);
    struct timeval limit={.tv_sec=1};
    if (fd<0 || setsockopt(fd,SOL_SOCKET,SO_RCVTIMEO,&limit,sizeof(limit)) ||
        setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&limit,sizeof(limit)) ||
        connect(fd,(void*)&addr,sizeof(addr)) || !same_user(fd)) return 1;
    char command[1+IDLEN+sizeof(struct winsize)+sizeof(*to)]={op}, response[LIST_SIZE];
    size_t len=1;
    if (id) { size_t size=strlen(id); memcpy(command+1,id,size); len+=size; }
    struct termios cooked,raw;
    bool terminal=op=='A' || op=='R' || op=='J';
    if (terminal) {
        on(SIGINT,stop); on(SIGTERM,stop); on(SIGHUP,stop); on(SIGWINCH,winch);
        if (tcgetattr(0,&cooked) || !get_size(command+len)) return 1;
        raw=cooked; cfmakeraw(&raw);
        if (tcsetattr(0,TCSANOW,&raw)) return 1;
        len+=sizeof(struct winsize);
    }
    if (op=='J') { memcpy(command+len,to,sizeof(*to)); len+=sizeof(*to); }
    int result=1;
    if (send(fd,command,len,MSG_NOSIGNAL)==(ssize_t)len) {
        ssize_t n=recv(fd,response,sizeof(response),MSG_TRUNC);
        if (n>1 && n<=(ssize_t)sizeof(response) && op=='I' && response[0]=='K') {
            if (fwrite(response+1,1,n-1,stdout)==(size_t)n-1 && !fflush(stdout)) result=0;
        } else if (n==1 && response[0]=='K' && op!='I') {
            limit.tv_sec=0; setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&limit,sizeof(limit));
            result=terminal?proxy(fd):0;
        } else if (n==1 && response[0]=='B') {
            fputs("Relay SSH: session already attached or closing\r\n",stderr); result=2;
        } else if (n==1 && response[0]=='L') fputs("Relay SSH: session limit reached\r\n",stderr);
        else if (n==1 && response[0]=='M') fputs("Ambiguous session prefix. Use a longer ID.\n",stderr);
        else if (n==1 && response[0]=='N') {
            fputs("No matching session.\r\n",stderr); result=4;
        } else if (n==1 && response[0]=='E' && op=='J')
            fputs("Relay SSH: jump rejected. After upgrading the gateway, restart relay-ssh.service to enable jump.\r\n",stderr);
        else if (n==1 && response[0]=='E' && (op=='I' || op=='T' || op=='X' || op=='R'))
            fputs("Command unsupported by the running server. An update takes effect at its next start.\r\n",stderr);
    }
    if (terminal) tcsetattr(0,TCSANOW,&cooked);
    close(fd);
    return result;
}
static void usage(FILE *out) {
    fputs("Relay SSH managed file: relay-server v1\n"
          "Usage: relay-server list | ls\n"
          "       relay-server stop PREFIX | stop --all  (keep the service running)\n"
          "       relay-server jump ID HOST PORT USER  (start SSH on this gateway; resume with resume ID)\n"
          "       relay-server attach ID | resume ID | end ID | serve | status | version\n"
          "ID is 32 lowercase hex digits. PREFIX is a unique 8-32 digit prefix.\n",out);
}
int main(int argc,char **argv) {
    if (argc==2 && !strcmp(argv[1],"version")) { puts("relay-server 1.2.0"); return 0; }
    if (argc==2 && (!strcmp(argv[1],"--help") || !strcmp(argv[1],"-h"))) { usage(stdout); return 0; }
    bool serving=argc==2 && !strcmp(argv[1],"serve");
    char op=0;
    const char *id=NULL;
    struct destination to={0};
    if (argc==6 && !strcmp(argv[1],"jump") && strlen(argv[2])==IDLEN &&
        valid_prefix(argv[2],IDLEN) && destination_args(&to,argv[3],argv[4],argv[5])) {
        op='J'; id=argv[2];
    }
    if (argc==2 && !strcmp(argv[1],"status")) op='S';
    if (argc==2 && (!strcmp(argv[1],"list") || !strcmp(argv[1],"ls"))) op='I';
    if (argc==3) {
        if (!strcmp(argv[1],"stop") && !strcmp(argv[2],"--all")) op='X';
        else if (valid_prefix(argv[2],strlen(argv[2]))) {
            id=argv[2];
            if (!strcmp(argv[1],"stop")) op='T';
            if (strlen(id)==IDLEN && !strcmp(argv[1],"attach")) op='A';
            if (strlen(id)==IDLEN && !strcmp(argv[1],"resume")) op='R';
            if (strlen(id)==IDLEN && !strcmp(argv[1],"end")) op='E';
        }
    }
    if (!serving && !op) { usage(stderr); return 64; }
    umask(0077);
    int lock=runtime(serving);
    if (lock<0) {
        if (op=='I' || op=='T' || op=='X') fputs("Relay Server unavailable for this user.\n",stderr);
        return 1;
    }
    int rc=serving?serve():client(op,id,&to);
    close(lock);
    return rc;
}
