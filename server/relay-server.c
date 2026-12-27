/* Relay SSH PTY host, Linux only. SOCK_SEQPACKET frames consist of a command
 * byte, a 32-byte lowercase hex session id for A/R/E/J, and native winsize for A/R/J/W.
 * R resumes an existing session only. A creates a session if absent.
 * J appends a fixed-size destination and only creates new SSH sessions.
 * Y probes resize notifications, M probes input mode restoration.
 * A/R/J accept an optional trailing byte 1
 * for per-client viewport OSC. Classic clients receive the original stream.
 * After 'K' the server sends terminal output; client packets are D+bytes or W.
 * I lists sessions, Q returns JSON metadata, T+prefix stops a unique match,
 * X stops all sessions. P stages a jump password after V checks support.
 * U is reserved for the verified askpass child of a pending SSH process.
 * The server does not execute command strings supplied over the socket. */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <ghostty/vt.h>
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
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { SLOTS=24, PEERS=48, IDLEN=32, PREFIX=8, BLOCK=16384, KEEP=32768, LINE=4096,
       LIST_SIZE=(SLOTS+1)*768, DETACHED=3, MAX_CLIENTS=16,
       OUTPUT=256*1024, DRAINING=-2,
       SECRET_MAX=4096, PREPARE_TTL=60000 };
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
static struct ticket tickets[SLOTS];
static void wipe(void *data,size_t len) {
    volatile unsigned char *p=data;
    while (len--) *p++=0;
}
static void forget(struct ticket *t) {
    if (!t || !t->secret) return;
    wipe(t->secret,SECRET_MAX);
    munmap(t->secret,SECRET_MAX);
    if (t->executable>=0) close(t->executable);
    memset(t,0,sizeof(*t));
}
static struct ticket *lookup_ticket(const char *id) {
    for (int i=0;i<SLOTS;i++) if (tickets[i].secret && !memcmp(tickets[i].id,id,IDLEN))
        return &tickets[i];
    return NULL;
}
static bool valid_password(const unsigned char *data,size_t len) {
    return len && len<=SECRET_MAX && !memchr(data,0,len) &&
           !memchr(data,'\r',len) && !memchr(data,'\n',len);
}
static unsigned char *secure_page(void) {
    unsigned char *data=mmap(NULL,SECRET_MAX,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    if (data==MAP_FAILED) return NULL;
    if (mlock(data,SECRET_MAX) || madvise(data,SECRET_MAX,MADV_DONTDUMP) ||
            madvise(data,SECRET_MAX,MADV_DONTFORK)) {
        munmap(data,SECRET_MAX);
        return NULL;
    }
    return data;
}
/* Resolve once, then execute the same file descriptor. Skip relative PATH
 * entries and refuse scripts or group/world-writable clients in password mode. */
static int ssh_executable(void) {
    const char *path=getenv("PATH");
    char file[PATH_MAX];
    while (path && *path) {
        size_t len=strcspn(path,":");
        if (*path=='/' && len+5<=sizeof(file)) {
            memcpy(file,path,len);
            memcpy(file+len,"/ssh",5);
            int fd=open(file,O_RDONLY|O_CLOEXEC|O_NONBLOCK);
            if (fd>=0) {
                struct stat st;
                char magic[4];
                if (!fstat(fd,&st) && S_ISREG(st.st_mode) && !(st.st_mode&0022) &&
                        !access(file,X_OK) && pread(fd,magic,4,0)==4 && !memcmp(magic,"\177ELF",4))
                    return fd;
                close(fd);
                return -1;
            }
        }
        path=path[len]?path+len+1:NULL;
    }
    return -1;
}
static bool same_image(pid_t pid,int fd) {
    char file[64];
    struct stat a,b;
    snprintf(file,sizeof(file),"/proc/%ld/exe",(long)pid);
    return !stat(file,&a) && !fstat(fd,&b) && a.st_dev==b.st_dev && a.st_ino==b.st_ino;
}
static pid_t helper_parent(int fd) {
    // The daemon trusts neither an ID nor a claimed PID from the helper.
    struct ucred cr;
    socklen_t len=sizeof(cr);
    if (getsockopt(fd,SOL_SOCKET,SO_PEERCRED,&cr,&len) || len!=sizeof(cr) ||
            cr.uid!=getuid() || cr.pid<=1) return 0;
    int exe=open("/proc/self/exe",O_PATH|O_CLOEXEC);
    if (exe<0) return 0;
    bool same=same_image(cr.pid,exe);
    close(exe);
    if (!same) return 0;
    char path[64],line[256];
    snprintf(path,sizeof(path),"/proc/%ld/status",(long)cr.pid);
    FILE *f=fopen(path,"re");
    if (!f) return 0;
    int parent=0;
    while (fgets(line,sizeof(line),f)) if (sscanf(line,"PPid: %d",&parent)==1) break;
    fclose(f);
    return parent;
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
static bool sgr_param(unsigned char c) {
    return (c>='0' && c<='9') || c==';' || c==':';
}
static void begin_csi(struct history *h) {
    h->skip=CSI;
    h->csi[0]=27; h->csi[1]='['; h->csi_len=2;
}
static void csi_byte(struct history *h,unsigned char c) {
    if (c>=64 && c<=126) {
        h->skip=TEXT;
        if (h->formatted && c=='C' && h->csi_len>=3 && h->csi_len<=6) {
            // The VT formatter emits a forward move for unoccupied cells.
            unsigned spaces=0;
            for (unsigned i=2;i<h->csi_len;i++) {
                if (h->csi[i]<'0' || h->csi[i]>'9') return;
                spaces=spaces*10+h->csi[i]-'0';
            }
            if (spaces>LINE-h->len) { h->overflow=true; return; }
            memset(h->line+h->len,' ',spaces);
            h->len+=spaces;
            return;
        }
        if (c!='m' || !h->csi_len || h->overflow) return;
        h->csi[h->csi_len++]='m';
        if (h->csi_len>LINE-h->len) { h->overflow=true; return; }
        memcpy(h->line+h->len,h->csi,h->csi_len);
        h->len+=h->csi_len;
    } else if (h->csi_len && h->csi_len<SGR_MAX-1 && sgr_param(c)) {
        h->csi[h->csi_len++]=(char)c;
    } else {
        h->csi_len=0; // private, intermediate, invalid or oversized sequence
    }
}
static void backspace(struct history *h) {
    // Skip trailing style changes and erase one UTF-8 character before them.
    unsigned end=h->len;
    while (end>=3 && h->line[end-1]=='m') {
        unsigned i=end-1;
        while (i && sgr_param(h->line[i-1])) i--;
        if (i<2 || h->line[i-1]!='[' || h->line[i-2]!=27) break;
        end=i-2;
    }
    if (!end) return;
    unsigned start=end;
    while (start && ((unsigned char)h->line[--start]&192)==128) {}
    memmove(h->line+start,h->line+end,h->len-end);
    h->len-=end-start;
}
static bool replayable(struct history *h) {
    const char *bad[]={"::TRZSZ:", "#DATA:", "#MD5:", "#CFG:", "#NAME:", "#NUM:", "#SUCC:",
        "#SIZE:", "#ACT:", "#FAIL:", "#fail:", "#EXIT:", NULL};
    if (h->overflow || h->skip==STRING || h->skip==ST) return false;
    // Ignore styling when matching transfer markers split by an SGR change.
    char plain[LINE+1];
    unsigned len=0;
    for (unsigned i=0;i<h->len;i++) {
        if (h->line[i]!=27) plain[len++]=h->line[i];
        else while (i<h->len && h->line[i]!='m') i++;
    }
    plain[len]=0;
    for (int i=0;bad[i];i++) if (strstr(plain,bad[i])) return false;
    return true;
}
static char pop_history(struct history *h) {
    char c=h->ring[h->off];
    h->off=(h->off+1)%KEEP;
    h->used--;
    return c;
}
static void discard_line(struct history *h) {
    // A colour may span thousands of lines. Carry a bounded sequence of style
    // changes from evicted lines so the oldest retained line still has a style.
    while (h->used) {
        char c=pop_history(h);
        if (c=='\n') break;
        if (c!=27) continue;
        char seq[SGR_MAX]={27};
        unsigned n=1;
        while (h->used && n<sizeof(seq) && seq[n-1]!='m') seq[n++]=pop_history(h);
        if (seq[n-1]!='m') continue;
        if (n==3 || (seq[2]=='0' && (seq[3]=='m' || seq[3]==';'))) h->carry_len=0;
        if (n==3 || (n==4 && seq[2]=='0')) continue;
        if (h->carry_len+n>CARRY_MAX) h->carry_len=0;
        memcpy(h->carry+h->carry_len,seq,n);
        h->carry_len+=n;
    }
}
static void save_line(struct history *h) {
    bool safe=replayable(h);
    if (safe || h->formatted) {
        if (!safe) h->len=0; // redact the line without shifting the cursor
        unsigned need=h->len+2;
        while (h->used+need+h->carry_len>KEEP) discard_line(h);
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
        if (!h->utf && c==0x9b) { begin_csi(h); continue; }
        if (!h->utf && (c==0x90 || (c>=0x9d && c<=0x9f))) { h->skip=STRING; continue; }
        if (c==27) { h->skip=ESC; h->utf=0; continue; }
        if (h->skip==ESC) {
            if (c=='[') begin_csi(h);
            else if (c && strchr("]P^_X",c)) h->skip=STRING;
            else h->skip=(c>=32 && c<=47)?INTERMEDIATE:TEXT;
            continue;
        }
        if (h->skip==CSI) { csi_byte(h,c); continue; }
        if (h->skip==INTERMEDIATE) {
            if (c>=48 && c<=126) h->skip=TEXT;
            continue;
        }
        if (c=='\n') { h->utf=0; save_line(h); continue; }
        if (c=='\b') {
            backspace(h);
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
/* A peer owns its output, including snapshots. A lagging display can be
 * resynchronized without blocking other readers or losing PTY input. */
struct peer {
    int fd,slot;
    long long deadline;
    struct winsize size;
    uint64_t focus;
    unsigned head, queued;
    bool behind, viewport;
};
struct session {
    char id[IDLEN];
    pid_t pid;
    int fd, owner;
    bool exited;
    long long terminate;
    time_t activity;
    struct destination to;
    GhosttyTerminal vt;
    struct history history;
    struct winsize size;
    unsigned char in[BLOCK];
    unsigned inlen;
};
static struct peer peers[PEERS];
static unsigned char output[PEERS][OUTPUT];
static struct session sessions[SLOTS];
static uint64_t focus;
static unsigned clients(int slot) {
    unsigned count=0;
    for (int p=0;p<PEERS;p++) if (peers[p].slot==slot) count++;
    return count;
}
static void write_history(int p,struct history *h) {
    struct peer *c=&peers[p];
    memcpy(output[p]+c->queued,h->carry,h->carry_len);
    c->queued+=h->carry_len;
    for (unsigned i=0;i<h->used;i++) output[p][c->queued++]=h->ring[(h->off+i)%KEEP];
    if (!h->utf && replayable(h)) {
        memcpy(output[p]+c->queued,h->line,h->len);
        c->queued+=h->len;
    }
}
static bool screen_size(const struct winsize *ws) {
    return ws->ws_col && ws->ws_col<=512 && ws->ws_row && ws->ws_row<=256;
}
static void init_screen(struct session *s,const struct winsize *ws) {
    if (!screen_size(ws)) return;
    GhosttyTerminal vt=NULL;
    if (ghostty_terminal_new(NULL,&vt,ws->ws_col,ws->ws_row)!=GHOSTTY_SUCCESS) return;
    // This passive mirror has no PTY callback, images, or filesystem access.
    uint64_t images=0;
    size_t history=512*1024, lines=384;
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT,&images);
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES,&history);
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES,&lines);
    s->vt=vt;
}
/* Restore only input modes that are still enabled on the live terminal.
 * Never record and replay arbitrary CSI, clipboard commands or device queries.
 * SGR pixel coordinates must be selected after ordinary SGR if both are set. */
static bool restore_input_modes(GhosttyTerminal vt,int p) {
    static const uint16_t modes[]={1,9,1000,1002,1003,1004,1005,1006,1015,1016,2004,2048};
    struct peer *c=&peers[p];
    for (size_t i=0;i<sizeof(modes)/sizeof(modes[0]);i++) {
        // Enabling in-band size reports can immediately produce a reply.
        // Only viewport-aware clients know to suppress it while previewing.
        if (modes[i]==2048 && !c->viewport) continue;
        GhosttyTerminalModeConfig mode={.mode=ghostty_mode_new(modes[i],false)};
        if (ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_MODE,&mode)!=GHOSTTY_SUCCESS ||
                !mode.value) continue;
        int n=snprintf((char*)output[p]+c->queued,OUTPUT-c->queued,
                       "\033[?%uh",(unsigned)modes[i]);
        if (n<=0 || (size_t)n>=OUTPUT-c->queued) return false;
        c->queued+=(unsigned)n;
    }
    return true;
}
static bool snapshot(struct session *s,int p) {
    struct peer *c=&peers[p];
    GhosttyTerminal vt=s->vt;
    if (!vt) return false;
    GhosttyFormatter fmt=NULL;
    GhosttyRenderState render=NULL;
    GhosttyFormatterFormat format=GHOSTTY_FORMATTER_FORMAT_VT;
    GhosttyFormatterExtras extras=GHOSTTY_FORMATTER_EXTRA_STYLE;
    GhosttyRenderStateCursor cursor=GHOSTTY_INIT_SIZED(GhosttyRenderStateCursor);
    GhosttyTerminalScreen screen;
    bool trim=false,ok=false,visible;
    uint16_t x,y;
    size_t count=0;
    // Shared scratch space: the daemon processes one replay at a time.
    static uint8_t buf[2*1024*1024];
    static struct history filtered;
    if (ghostty_formatter_terminal_new(NULL,&fmt,vt)!=GHOSTTY_SUCCESS ||
        ghostty_formatter_set(fmt,GHOSTTY_FORMATTER_OPT_EMIT,&format)!=GHOSTTY_SUCCESS ||
        ghostty_formatter_set(fmt,GHOSTTY_FORMATTER_OPT_TRIM,&trim)!=GHOSTTY_SUCCESS ||
        ghostty_formatter_set(fmt,GHOSTTY_FORMATTER_OPT_EXTRAS,&extras)!=GHOSTTY_SUCCESS ||
        ghostty_formatter_format_buf(fmt,buf,sizeof(buf),&count)!=GHOSTTY_SUCCESS ||
        ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_CURSOR_X,&x)!=GHOSTTY_SUCCESS ||
        ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_CURSOR_Y,&y)!=GHOSTTY_SUCCESS ||
        ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_CURSOR_VISIBLE,&visible)!=GHOSTTY_SUCCESS ||
        ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN,&screen)!=GHOSTTY_SUCCESS ||
        ghostty_render_state_new(NULL,&render)!=GHOSTTY_SUCCESS ||
        ghostty_render_state_update(render,vt)!=GHOSTTY_SUCCESS ||
        ghostty_render_state_get(render,GHOSTTY_RENDER_STATE_DATA_CURSOR,&cursor)!=GHOSTTY_SUCCESS) goto done;
    // Keep the same allowlist as the text fallback. Generate all non-SGR
    // controls ourselves from state, never from an untrusted escape sequence.
    memset(&filtered,0,sizeof(filtered));
    filtered.formatted=true;
    remember(&filtered,buf,count);
    if (screen==GHOSTTY_TERMINAL_SCREEN_ALTERNATE) {
        memcpy(output[p]+c->queued,"\033[?1049h",8);
        c->queued+=8;
    }
    write_history(p,&filtered);
    if (!restore_input_modes(vt,p)) goto done;
    unsigned shape=cursor.visual_style==GHOSTTY_CURSOR_STYLE_BAR?5:
                   cursor.visual_style==GHOSTTY_CURSOR_STYLE_UNDERLINE?3:1;
    int n=snprintf((char*)output[p]+c->queued,OUTPUT-c->queued,
                   "\033[%u;%uH\033[%u q\033[?25%c",y+1u,x+1u,shape+!cursor.blinking,visible?'h':'l');
    if (n>0 && (size_t)n<OUTPUT-c->queued) { c->queued+=(unsigned)n; ok=true; }
done:
    if (render) ghostty_render_state_free(render);
    if (fmt) ghostty_formatter_free(fmt);
    return ok;
}
static void queue_bytes(int p,const unsigned char *data,unsigned len) {
    struct peer *c=&peers[p];
    if (c->behind) return;
    if (len>OUTPUT-c->queued) {
        // Replace only the slow viewer's backlog with a sanitized screen
        // when its socket next becomes writable, including fresh dimensions.
        c->behind=true;
        c->queued=0;
        return;
    }
    unsigned start=(c->head+c->queued)%OUTPUT;
    unsigned first=len>OUTPUT-start?OUTPUT-start:len;
    memcpy(output[p]+start,data,first);
    if (len>first) memcpy(output[p],data+first,len-first);
    c->queued+=len;
}
static void viewport(const struct session *s,int p) {
    if (!peers[p].viewport) return;
    char message[64];
    int n=snprintf(message,sizeof(message),"\033]777;PawSSH;size;%u;%u;%d\007",
                   (unsigned)s->size.ws_col,(unsigned)s->size.ws_row,s->owner==p);
    if (n>0 && (size_t)n<sizeof(message)) queue_bytes(p,(const unsigned char*)message,(unsigned)n);
}
static void update_views(const struct session *s) {
    for (int p=0;p<PEERS;p++) if (peers[p].slot==s-sessions) viewport(s,p);
}
static void replay(struct session *s,int p,bool reset) {
    struct peer *c=&peers[p];
    // Cancel an incomplete stream before repainting an overrun display.
    const char clear[]="\030\033c";
    c->head=0;
    c->behind=false;
    c->queued=0;
    viewport(s,p);
    if (reset) queue_bytes(p,(const unsigned char*)clear,sizeof(clear)-1);
    unsigned prefix=c->queued;
    if (snapshot(s,p)) return;
    c->queued=prefix;
    write_history(p,&s->history);
}
static void resize_session(struct session *s,struct winsize *ws,bool redraw);
static void detach(int p) {
    int slot=peers[p].slot;
    close(peers[p].fd);
    peers[p]=(struct peer){.fd=-1,.slot=-1};
    if (slot<0 || sessions[slot].owner!=p) return;
    // When the active viewer leaves, restore the last other viewer's grid.
    struct session *s=&sessions[slot];
    s->owner=-1;
    for (int i=0;i<PEERS;i++)
        if (peers[i].slot==slot && (s->owner<0 || peers[i].focus>peers[s->owner].focus))
            s->owner=i;
    if (s->owner>=0) {
        resize_session(s,&peers[s->owner].size,false);
        update_views(s);
    }
}
static void close_session(struct session *s) {
    forget(lookup_ticket(s->id));
    if (s->vt) { ghostty_terminal_free(s->vt); s->vt=NULL; }
    s->owner=-1;
    for (int p=0;p<PEERS;p++) if (peers[p].slot==s-sessions) detach(p);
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
            forget(lookup_ticket(s->id));
            s->exited=true;
            if (s->fd<0) memset(s,0,sizeof(*s));
        }
    }
}
static void exec_child(struct destination *to,struct ticket *ticket) {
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
        if (ticket) {
            struct rlimit core={0,0};
            if (setrlimit(RLIMIT_CORE,&core)) _exit(126);
            char helper[PATH_MAX];
            ssize_t n=readlink("/proc/self/exe",helper,sizeof(helper)-1);
            if (n<=0 || n>=(ssize_t)sizeof(helper)-1) _exit(126);
            helper[n]=0;
            unsetenv("SSH_AUTH_SOCK");
            unsetenv("SSH_ASKPASS_PROMPT");
            if (setenv("SSH_ASKPASS",helper,1) || setenv("SSH_ASKPASS_REQUIRE","force",1) ||
                    setenv("RELAY_ASKPASS_HELPER","1",1) || setenv("LC_ALL","C",1)) _exit(126);
            // Do not let host aliases, proxy commands or another auth method
            // redirect the saved password. OpenSSH still verifies known_hosts.
            char *args[]={"ssh","-F","/dev/null","-tt","-oStrictHostKeyChecking=ask",
                          "-oUserKnownHostsFile=${HOME}/.ssh/known_hosts","-oForwardAgent=no",
                          "-oClearAllForwardings=yes","-oServerAliveInterval=30",
                          "-oNumberOfPasswordPrompts=1","-oKbdInteractiveAuthentication=no",
                          "-oPubkeyAuthentication=no","-oPreferredAuthentications=password",
                          "-p",to->port,"-l",to->user,"--",to->host,NULL};
            fexecve(ticket->executable,args,environ);
            _exit(127);
        }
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
    struct ticket *ticket=lookup_ticket(id);
    if (ticket && (!to || ticket->ssh || ticket->expires<=now() ||
            strcmp(ticket->to.host,to->host) || strcmp(ticket->to.user,to->user) ||
            strcmp(ticket->to.port,to->port))) {
        forget(ticket);
        return false;
    }
    int master;
    pid_t pid=forkpty(&master,NULL,NULL,ws);
    if (!pid) exec_child(to,ticket);
    if (pid<0) { forget(ticket); return false; }
    if (ticket) ticket->ssh=pid;
    memset(s,0,sizeof(*s));
    memcpy(s->id,id,IDLEN);
    s->pid=pid; s->fd=master; s->owner=-1; s->activity=time(NULL);
    if (to) s->to=*to;
    if (fcntl(master,F_SETFD,FD_CLOEXEC) || fcntl(master,F_SETFL,O_NONBLOCK)) {
        close_session(s); return false;
    }
    s->size=*ws;
    init_screen(s,ws);
    return true;
}
static void resize_session(struct session *s,struct winsize *ws,bool redraw) {
    struct winsize old;
    bool same=!ioctl(s->fd,TIOCGWINSZ,&old) && !memcmp(&old,ws,sizeof(old));
    if (ioctl(s->fd,TIOCSWINSZ,ws)) return;
    s->size=*ws;
    if (!same && s->vt && (!screen_size(ws) ||
            ghostty_terminal_resize(s->vt,ws->ws_col,ws->ws_row,
                ws->ws_xpixel/ws->ws_col,ws->ws_ypixel/ws->ws_row)!=GHOSTTY_SUCCESS)) {
        ghostty_terminal_free(s->vt);
        s->vt=NULL;
    }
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
static void list_sessions(int p,bool json) {
    // valid_destination permits only a safe ASCII subset in host/user. The
    // initial zeroed destination represents direct logins. Never expose text.
    char buf[LIST_SIZE];
    size_t len=(size_t)snprintf(buf,sizeof(buf),"%s",json?
        "K{\"version\":1,\"sessions\":[" : "KID\tPID\tSTATE\tROWS\tCOLS\n");
    bool first=true;
    for (int i=0;i<SLOTS;i++) {
        const struct session *s=&sessions[i];
        if (!active(s)) continue;
        struct winsize ws={0};
        ioctl(s->fd,TIOCGWINSZ,&ws);
        unsigned count=clients(i);
        int n;
        if (json) {
            n=snprintf(buf+len,sizeof(buf)-len,
                       "%s{\"id\":\"%.*s\",\"pid\":%ld,\"clients\":%u,\"rows\":%u,\"cols\":%u,"
                       "\"host\":\"%s\",\"user\":\"%s\",\"port\":%d,\"last_activity\":%lld}",
                       first?"":",",IDLEN,s->id,(long)s->pid,count,(unsigned)ws.ws_row,
                       (unsigned)ws.ws_col,s->to.host,s->to.user,atoi(s->to.port),(long long)s->activity);
        } else {
            n=snprintf(buf+len,sizeof(buf)-len,"%.*s\t%ld\t%s\t%u\t%u\n",
                       short_id(s),s->id,(long)s->pid,count?"attached":"detached",
                       (unsigned)ws.ws_row,(unsigned)ws.ws_col);
        }
        if (n<0 || (size_t)n>=sizeof(buf)-len) { reply(p,'E'); return; }
        len+=(size_t)n;
        first=false;
    }
    if (json) {
        if (sizeof(buf)-len<3) { reply(p,'E'); return; }
        memcpy(buf+len,"]}\n",3); len+=3;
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
static bool prepare_jump(const char *data,unsigned char *password,size_t n) {
    struct destination to;
    if (n<=PREPARE_HEADER || n>PREPARE_HEADER+SECRET_MAX || !valid_prefix(data+1,IDLEN)) return false;
    memcpy(&to,data+1+IDLEN,sizeof(to));
    size_t len=n-PREPARE_HEADER;
    if (!valid_destination(&to) || !valid_password(password,len) || lookup_ticket(data+1)) return false;
    struct ticket *t=NULL;
    for (int i=0;i<SLOTS;i++) {
        if (sessions[i].pid && !memcmp(sessions[i].id,data+1,IDLEN)) return false;
        if (!tickets[i].secret) t=&tickets[i];
    }
    if (!t) return false;
    int executable=ssh_executable();
    if (executable<0) return false;
    t->secret=password;
    memcpy(t->id,data+1,IDLEN);
    t->to=to;
    t->len=len;
    t->expires=now()+PREPARE_TTL;
    t->executable=executable;
    return true;
}
/* Read directly into locked storage rather than a pageable staging buffer.
 * The password remains in this same allocation until consumed or expired. */
static void receive_prepare(int p) {
    unsigned char *password=secure_page();
    if (!password) { reply(p,'E'); return; }
    char header[PREPARE_HEADER];
    struct iovec parts[]={{header,sizeof(header)},{password,SECRET_MAX}};
    struct msghdr msg={.msg_iov=parts,.msg_iovlen=2};
    ssize_t n=recvmsg(peers[p].fd,&msg,MSG_TRUNC);
    if (n>0 && prepare_jump(header,password,(size_t)n)) {
        reply(p,'K');
    } else {
        wipe(password,SECRET_MAX);
        munmap(password,SECRET_MAX);
        reply(p,'E');
    }
}
static void askpass_request(int p,const char *prompt,size_t len) {
    int fd=peers[p].fd;
    pid_t parent=helper_parent(fd);
    if (parent>1) for (int i=0;i<SLOTS;i++) {
        struct ticket *t=&tickets[i];
        if (!t->secret || t->ssh!=parent) continue;
        char expected[544];
        int size=snprintf(expected,sizeof(expected),"%s@%s's password: ",t->to.user,t->to.host);
        if (size>0 && (size_t)size==len && !memcmp(expected,prompt,len) &&
                t->expires>now() && same_image(parent,t->executable))
            send(fd,t->secret,t->len,MSG_NOSIGNAL);
        // One request, including a bad prompt or a failed send, uses the ticket.
        forget(t);
        break;
    }
    detach(p);
}
static void request(int p,const char *buf,ssize_t n) {
    if (buf[0]=='U') { askpass_request(p,buf+1,n-1); return; }
    if (n==1 && (buf[0]=='S' || buf[0]=='C' || buf[0]=='V' || buf[0]=='Y' || buf[0]=='M')) {
        reply(p,'K'); return;
    }
    if (n==1 && buf[0]=='I') { list_sessions(p,false); return; }
    if (buf[0]=='Q' && (n==1 || (n==2 && buf[1]==1))) { list_sessions(p,true); return; }
    if (buf[0]=='T') { stop_session(p,buf+1,n-1); return; }
    if (n==1 && buf[0]=='X') {
        for (int i=0;i<SLOTS;i++) {
            forget(&tickets[i]);
            if (active(&sessions[i])) close_session(&sessions[i]);
        }
        reply(p,'K'); return;
    }
    bool end=buf[0]=='E',resume=buf[0]=='R',jump=buf[0]=='J';
    struct destination to;
    size_t expected=1+IDLEN+(end ? 0 : sizeof(struct winsize))+(jump ? sizeof(to) : 0);
    bool notify=!end && (size_t)n==expected+1 && buf[expected]==1;
    if ((!end && !resume && !jump && buf[0]!='A') || (size_t)n!=expected+notify ||
        !valid_prefix(buf+1,IDLEN)) { reply(p,'E'); return; }
    struct winsize ws={0};
    if (!end) {
        memcpy(&ws,buf+1+IDLEN,sizeof(ws));
        if (!ws.ws_row || !ws.ws_col) { reply(p,'E'); return; }
    }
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
        forget(lookup_ticket(buf+1));
        if (match>=0 && sessions[match].fd>=0) close_session(&sessions[match]);
        reply(p,'K'); return;
    }
    if (resume && (match<0 || !active(&sessions[match]) || sessions[match].exited)) {
        reply(p,'N'); return;
    }
    // Reserve connection slots for status, list, end and stop commands.
    unsigned total=0;
    for (int i=0;i<PEERS;i++) if (peers[i].slot>=0) total++;
    if (total>=PEERS-4) { reply(p,'L'); return; }
    bool existing=match>=0;
    if (existing) {
        struct session *s=&sessions[match];
        /* R explicitly shares a session. Keep the old A/J guard against
         * accidental collisions and changing the target of an existing ID. */
        if (jump || (s->to.host[0] && !resume) || s->fd<0 || s->exited) {
            reply(p,'B'); return;
        }
        for (int i=0;i<PEERS;i++) if (peers[i].slot==match) {
            char byte;
            if (!recv(peers[i].fd,&byte,1,MSG_PEEK|MSG_DONTWAIT)) detach(i);
        }
        unsigned count=clients(match);
        if (count && !resume) { reply(p,'B'); return; }
        if (count>=MAX_CLIENTS) { reply(p,'L'); return; }
        // Only a lone reattachment resizes. Joining a live session starts
        // as a preview until this peer actually sends input.
        if (!count) resize_session(s,&ws,true);
    } else {
        match=free_slot;
        if (match<0) { reply(p,'L'); return; }
        if (!start_session(&sessions[match],buf+1,&ws,jump?&to:NULL)) { reply(p,'E'); return; }
    }
    peers[p].slot=match;
    peers[p].size=ws;
    peers[p].viewport=notify;
    struct session *s=&sessions[match];
    if (s->owner<0) {
        s->owner=p;
        peers[p].focus=++focus;
        s->activity=time(NULL);
    }
    if (existing) replay(s,p,false);
    else viewport(s,p);
    reply(p,'K');
}
static bool retry(void) { return errno==EAGAIN || errno==EINTR; }
static void peer_event(int p,short events) {
    struct peer *c=&peers[p];
    int fd=c->fd;
    struct session *s=c->slot<0?NULL:&sessions[c->slot];
    if (events&(POLLERR|POLLNVAL)) { detach(p); return; }
    // Finish any partial PTY write before another client can take ownership.
    if ((events&POLLIN) && c->slot!=DRAINING && (!s || !s->inlen)) {
        char b[1+BLOCK];
        if (!s) {
            ssize_t first=recv(fd,b,1,MSG_PEEK);
            if (first<0 && retry()) return;
            if (first==1 && b[0]=='P') { receive_prepare(p); return; }
        }
        ssize_t n=recv(fd,b,sizeof(b),MSG_TRUNC);
        if (n<0 && retry()) return;
        if (n<=0 || n>(ssize_t)sizeof(b)) { wipe(b,sizeof(b)); detach(p); return; }
        if (!s) {
            request(p,b,n);
            wipe(b,n);
            return;
        }
        if (b[0]=='D' && n>1) {
            // Never coalesce bytes from two viewers under one PTY geometry.
            // Apply the writer's latest physical size BEFORE its first byte.
            if (s->owner!=p) {
                s->owner=p;
                resize_session(s,&c->size,false);
                update_views(s);
            }
            c->focus=++focus;
            s->activity=time(NULL);
            ssize_t written=write(s->fd,b+1,n-1);
            if (!written || (written<0 && !retry())) { close_session(s); return; }
            if (written<0) written=0;
            s->inlen=(unsigned)(n-1-written);
            if (s->inlen) memcpy(s->in,b+1+written,s->inlen);
        } else if (b[0]=='W' && n==1+sizeof(struct winsize)) {
            memcpy(&c->size,b+1,sizeof(c->size));
            if (!c->size.ws_row || !c->size.ws_col) { detach(p); return; }
            if (s->owner==p && memcmp(&s->size,&c->size,sizeof(c->size))) {
                resize_session(s,&c->size,false);
                update_views(s);
                s->activity=time(NULL);
            }
        } else { detach(p); return; }
    } else if (events&POLLHUP) { detach(p); return; }
    if (events&POLLOUT) {
        if (s && c->behind) replay(s,p,true);
        if (!c->queued) return;
        size_t len=c->queued>BLOCK?BLOCK:c->queued;
        if (len>OUTPUT-c->head) len=OUTPUT-c->head;
        ssize_t n=send(fd,output[p]+c->head,len,MSG_NOSIGNAL);
        if (n<0 && retry()) return;
        if (n!=(ssize_t)len) { detach(p); return; }
        c->queued-=(unsigned)len;
        c->head=(c->head+len)%OUTPUT;
        if (c->slot==DRAINING && !c->queued) detach(p);
    }
}
/* Keep normal PTY backpressure for a single reader and for simultaneous
 * stalls. If one peer is healthy, no other peer may slow it down. */
static bool can_read(int slot) {
    bool connected=false;
    for (int p=0;p<PEERS;p++) if (peers[p].slot==slot) {
        if (!peers[p].behind && peers[p].queued<=OUTPUT-BLOCK) return true;
        connected=true;
    }
    return !connected;
}
static void broadcast(int slot,const unsigned char *data,unsigned len) {
    for (int p=0;p<PEERS;p++) if (peers[p].slot==slot) queue_bytes(p,data,len);
}
static void pty_event(struct session *s,short events) {
    if ((events&POLLOUT) && s->inlen) {
        ssize_t n=write(s->fd,s->in,s->inlen);
        if (n>0) {
            s->inlen-=(unsigned)n;
            memmove(s->in,s->in+n,s->inlen);
        } else if (n==0 || !retry()) { close_session(s); return; }
    }
    if ((events&(POLLIN|POLLHUP|POLLERR|POLLNVAL)) && can_read(s-sessions)) {
        unsigned char data[BLOCK];
        ssize_t n=read(s->fd,data,sizeof(data));
        if (n>0) {
            if (s->vt) ghostty_terminal_vt_write(s->vt,data,(size_t)n);
            remember(&s->history,data,n);
            s->activity=time(NULL);
            broadcast(s-sessions,data,(unsigned)n);
        } else if (n==0 || !retry()) {
            // A child may exit just after its last write. Drain pending output
            // independently before closing, without keeping the PTY slot busy.
            for (int p=0;p<PEERS;p++) if (peers[p].slot==s-sessions) {
                if (peers[p].behind) replay(s,p,true);
                if (peers[p].queued) {
                    peers[p].slot=DRAINING;
                    peers[p].deadline=now()+3000;
                }
            }
            close_session(s);
        }
    }
}
static int serve(void) {
    int fd=socket(AF_UNIX,SOCK_SEQPACKET|SOCK_CLOEXEC|SOCK_NONBLOCK,0);
    if (fd<0 || bind(fd,(void*)&addr,sizeof(addr)) || chmod(addr.sun_path,0600) || listen(fd,PEERS)) return 1;
    on(SIGPIPE,SIG_IGN); on(SIGINT,stop); on(SIGTERM,stop); on(SIGHUP,stop);
    prctl(PR_SET_CHILD_SUBREAPER,1,0,0,0);
    for (int i=0;i<PEERS;i++) peers[i]=(struct peer){.fd=-1,.slot=-1};
    unsigned turn=0;
    while (!stopping) {
        reap();
        struct pollfd fds[PEERS+SLOTS+1]={{fd,POLLIN,0}};
        long long ts=now();
        for (int p=0;p<PEERS;p++) {
            int slot=peers[p].slot;
            if (slot<0 && peers[p].fd>=0 && ts>peers[p].deadline) detach(p);
            short events=(slot==-1 || (slot>=0 && !sessions[slot].inlen))?POLLIN:0;
            if (peers[p].queued || peers[p].behind) events|=POLLOUT;
            fds[1+p]=(struct pollfd){peers[p].fd,events,0};
        }
        for (int i=0;i<SLOTS;i++) {
            if (tickets[i].secret && ts>=tickets[i].expires) forget(&tickets[i]);
            struct session *s=&sessions[i];
            if (s->pid && s->fd<0 && s->terminate && ts>=s->terminate) {
                kill(s->pid,SIGKILL); s->terminate=0;
            }
            short events=(active(s) && can_read(i)?POLLIN:0)|(s->inlen?POLLOUT:0);
            fds[1+PEERS+i]=(struct pollfd){s->pid && events?s->fd:-1,events,0};
        }
        if (poll(fds,1+PEERS+SLOTS,500)<0) { if (errno==EINTR) continue; break; }
        turn=(turn+1)%PEERS;
        for (int j=0;j<PEERS;j++) {
            int p=(turn+j)%PEERS;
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
            else peers[p]=(struct peer){.fd=c,.slot=-1,.deadline=now()+3000};
        }
    }
    close(fd); unlink(addr.sun_path);
    for (int i=0;i<SLOTS;i++) forget(&tickets[i]);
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
static int connect_daemon(void) {
    int fd=socket(AF_UNIX,SOCK_SEQPACKET|SOCK_CLOEXEC,0);
    struct timeval limit={.tv_sec=1};
    if (fd<0) return -1;
    if (setsockopt(fd,SOL_SOCKET,SO_RCVTIMEO,&limit,sizeof(limit)) ||
        setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&limit,sizeof(limit)) ||
        connect(fd,(void*)&addr,sizeof(addr)) || !same_user(fd)) {
        close(fd); return -1;
    }
    return fd;
}
static int send_password(const char *id,const struct destination *to) {
    if (isatty(STDIN_FILENO)) return 1;
    unsigned char *data=secure_page();
    if (!data) return 1;
    int rc=1,fd=-1;
    size_t len=0;
    for (;;) {
        unsigned char extra;
        ssize_t n=read(0,len==SECRET_MAX?&extra:data+len,len==SECRET_MAX?1:SECRET_MAX-len);
        wipe(&extra,sizeof(extra));
        if (n<0 && errno==EINTR) continue;
        if (n<0 || (n>0 && len==SECRET_MAX)) goto done;
        if (!n) break;
        len+=n;
    }
    if (!valid_password(data,len) || (fd=connect_daemon())<0) goto done;
    char header[PREPARE_HEADER]={'P'},response;
    memcpy(header+1,id,IDLEN);
    memcpy(header+1+IDLEN,to,sizeof(*to));
    struct iovec parts[]={{header,sizeof(header)},{data,len}};
    struct msghdr msg={.msg_iov=parts,.msg_iovlen=2};
    if (sendmsg(fd,&msg,MSG_NOSIGNAL)==(ssize_t)(sizeof(header)+len) &&
            recv(fd,&response,1,MSG_TRUNC)==1 && response=='K') rc=0;
done:
    wipe(data,SECRET_MAX);
    munmap(data,SECRET_MAX);
    if (fd>=0) close(fd);
    return rc;
}
static bool write_all(int fd,const void *data,size_t len) {
    const unsigned char *p=data;
    while (len) {
        ssize_t n=write(fd,p,len);
        if (n<0 && errno==EINTR) continue;
        if (n<=0) return false;
        len-=n; p+=n;
    }
    return true;
}
static int confirm_host(const char *prompt) {
    // OpenSSH force-askpass sends host-key questions to the helper too.
    // Let the user inspect the complete fingerprint and type an explicit yes.
    int tty=open("/dev/tty",O_RDWR|O_NOCTTY|O_CLOEXEC);
    if (tty<0) return 1;
    char answer[16]={0};
    size_t len=strlen(prompt);
    bool yes=len<=4096 && write_all(tty,prompt,len) &&
             read(tty,answer,sizeof(answer))==4 && !memcmp(answer,"yes\n",4);
    close(tty);
    wipe(answer,sizeof(answer));
    return yes && write_all(1,"yes\n",4)?0:1;
}
static int askpass(const char *prompt) {
    struct stat st;
    if (fstat(STDOUT_FILENO,&st) || !S_ISFIFO(st.st_mode)) return 1;
    const char *kind=getenv("SSH_ASKPASS_PROMPT");
    if (!strncmp(prompt,"The authenticity of host '",26) && strstr(prompt,"fingerprint") &&
        strstr(prompt,"(yes/no") && (!kind || !strcmp(kind,"confirm"))) return confirm_host(prompt);
    if (kind && *kind) return 1;
    size_t len=strlen(prompt);
    if (!len || len>543) return 1;
    int fd=connect_daemon();
    if (fd<0) return 1;
    char request[544]={'U'};
    memcpy(request+1,prompt,len);
    unsigned char *data=secure_page();
    if (!data) { close(fd); return 1; }
    ssize_t n=send(fd,request,len+1,MSG_NOSIGNAL)==(ssize_t)len+1?
        recv(fd,data,SECRET_MAX,MSG_TRUNC):-1;
    close(fd);
    int rc=n>0 && valid_password(data,(size_t)n) && write_all(1,data,n) &&
           write_all(1,"\n",1)?0:1;
    wipe(data,SECRET_MAX);
    munmap(data,SECRET_MAX);
    return rc;
}
static int client(char op,const char *id,const struct destination *to) {
    // The installer locks the same directory while checking for an idle
    // daemon. Release the shared lock on acknowledgement, before PTY I/O.
    int guard=-1;
    if (op=='A' || op=='J') {
        const char *home=getenv("HOME");
        char path[PATH_MAX];
        if (home && *home=='/' && snprintf(path,sizeof(path),"%s/.local/bin",home)<(int)sizeof(path)) {
            guard=open(path,O_RDONLY|O_DIRECTORY|O_CLOEXEC);
            if ((guard<0 && errno!=ENOENT) || (guard>=0 && flock(guard,LOCK_SH))) return 1;
        }
    }
    int fd=connect_daemon();
    if (fd<0) return 1;
    char command[1+IDLEN+sizeof(struct winsize)+sizeof(*to)+1]={op}, response[LIST_SIZE];
    size_t len=1;
    if (id) { size_t size=strlen(id); memcpy(command+1,id,size); len+=size; }
    struct termios cooked,raw;
    bool terminal=op=='A' || op=='R' || op=='J', listing=op=='I' || op=='Q';
    if (terminal) {
        on(SIGINT,stop); on(SIGTERM,stop); on(SIGHUP,stop); on(SIGWINCH,winch);
        if (tcgetattr(0,&cooked) || !get_size(command+len)) return 1;
        raw=cooked; cfmakeraw(&raw);
        if (tcsetattr(0,TCSANOW,&raw)) return 1;
        len+=sizeof(struct winsize);
    }
    if (op=='J') { memcpy(command+len,to,sizeof(*to)); len+=sizeof(*to); }
    // One capability check before opting in. A new binary may still be
    // talking to a 1.3.0 daemon while an in-place upgrade is pending.
    const char *preview=getenv("PAWSSH_VIEWPORT");
    if (terminal && preview && !strcmp(preview,"1") && !client('Y',NULL,NULL)) command[len++]=1;
    // Require the complete sharing protocol, not an older experimental
    // daemon which can list sessions but cannot prepare a jump password.
    if (op=='Q') command[len++]=1;
    int result=1;
    if (send(fd,command,len,MSG_NOSIGNAL)==(ssize_t)len) {
        ssize_t n=recv(fd,response,sizeof(response),MSG_TRUNC);
        if (guard>=0) close(guard);
        if (n>1 && n<=(ssize_t)sizeof(response) && listing && response[0]=='K') {
            if (fwrite(response+1,1,n-1,stdout)==(size_t)n-1 && !fflush(stdout)) result=0;
        } else if (n==1 && response[0]=='K' && !listing) {
            struct timeval limit={0}; setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&limit,sizeof(limit));
            result=terminal?proxy(fd):0;
        } else if (n==1 && response[0]=='B') {
            fputs("Relay SSH: session already attached or closing\r\n",stderr); result=2;
        } else if (n==1 && response[0]=='L') fputs("Relay SSH: session limit reached\r\n",stderr);
        else if (n==1 && response[0]=='M') fputs("Ambiguous session prefix. Use a longer ID.\n",stderr);
        else if (n==1 && response[0]=='N') {
            fputs("No matching session.\r\n",stderr); result=4;
        } else if (n==1 && response[0]=='E' && op=='J')
            fputs("Relay SSH: jump rejected. After upgrading the gateway, restart relay-ssh.service to enable jump.\r\n",stderr);
        else if (n==1 && response[0]=='E' && (listing || op=='T' || op=='X' || op=='R'))
            fputs("Command unsupported by the running server. An update takes effect at its next start.\r\n",stderr);
    }
    if (terminal) tcsetattr(0,TCSANOW,&cooked);
    close(fd);
    return result;
}
static void usage(FILE *out) {
    fputs("Relay SSH managed file: relay-server v1\n"
          "Usage: relay-server list [--json] | ls [--json]\n"
          "       relay-server stop PREFIX | stop --all  (keep the service running)\n"
          "       relay-server prepare-jump ID HOST PORT USER  (password via non-tty stdin)\n"
          "       relay-server jump ID HOST PORT USER  (start SSH on this gateway; resume with resume ID)\n"
          "       relay-server attach ID | resume ID | end ID | serve | version\n"
          "       relay-server status | color-status | resize-status | modes-status\n"
          "ID is 32 lowercase hex digits. PREFIX is a unique 8-32 digit prefix.\n",out);
}
int main(int argc,char **argv) {
    if (argc==2 && getenv("RELAY_ASKPASS_HELPER")) {
        struct rlimit core={0,0};
        if (setrlimit(RLIMIT_CORE,&core)) return 1;
        int dir=runtime(false);
        if (dir<0) return 1;
        int result=askpass(argv[1]);
        close(dir);
        return result;
    }
    if (argc==2 && !strcmp(argv[1],"version")) { puts("relay-server 1.3.2"); return 0; }
    if (argc==2 && (!strcmp(argv[1],"--help") || !strcmp(argv[1],"-h"))) { usage(stdout); return 0; }
    bool serving=argc==2 && !strcmp(argv[1],"serve");
    char op=0;
    const char *id=NULL;
    struct destination to={0};
    if (argc==6 && (!strcmp(argv[1],"jump") || !strcmp(argv[1],"prepare-jump")) && strlen(argv[2])==IDLEN &&
        valid_prefix(argv[2],IDLEN) && destination_args(&to,argv[3],argv[4],argv[5])) {
        op=!strcmp(argv[1],"jump")?'J':'P'; id=argv[2];
    }
    if (argc==2 && !strcmp(argv[1],"status")) op='S';
    if (argc==2 && !strcmp(argv[1],"color-status")) op='C';
    if (argc==2 && !strcmp(argv[1],"resize-status")) op='Y';
    if (argc==2 && !strcmp(argv[1],"modes-status")) op='M';
    if (argc==2 && (!strcmp(argv[1],"list") || !strcmp(argv[1],"ls"))) op='I';
    if (argc==3) {
        if ((!strcmp(argv[1],"list") || !strcmp(argv[1],"ls")) && !strcmp(argv[2],"--json")) op='Q';
        else if (!strcmp(argv[1],"stop") && !strcmp(argv[2],"--all")) op='X';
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
        if (op=='I' || op=='Q' || op=='T' || op=='X') fputs("Relay Server unavailable for this user.\n",stderr);
        return 1;
    }
    // Never transmit credential material to a legacy daemon.
    int rc=serving?serve():op=='P'?(client('V',NULL,NULL) || send_password(id,&to)):client(op,id,&to);
    close(lock);
    return rc;
}
