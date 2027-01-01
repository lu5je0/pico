/* Single-threaded PTY and peer dispatcher. A peer owns just one connection to a session. */
static bool retry(void) { return errno==EAGAIN || errno==EINTR; }
static void peer_event(int p,short events) {
    struct peer *c=&peers[p];
    int fd=c->fd;
    struct session *s=c->slot<0?NULL:&sessions[c->slot];
    if (events&(POLLERR|POLLNVAL)) { detach(p); return; }
    // Finish any partial PTY write before another client can take ownership.
    if ((events&POLLIN) && c->slot!=DRAINING && (!s || !s->inlen)) {
#ifdef PICO_LOCAL
        char *b=frames[p]+FRAME_HEADER;
        ssize_t n=read_frame(p);
        if (n<0 && retry()) return;
        if (n<=0) { detach(p); return; }
        if (!s) { request(p,b,n); return; }
#else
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
#endif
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
            // Negotiated window-change control. Never inject input into
            // sibling PTYs. Strip both tag bits before touching the child.
            bool take=c->group_resize && (c->size.ws_xpixel&0x8000) && (c->size.ws_ypixel&0x8000);
            if (take) {
                c->size.ws_xpixel&=0x7fff;
                c->size.ws_ypixel&=0x7fff;
                s->owner=p;
                c->focus=++focus;
            }
            if (take || (s->owner==p && memcmp(&s->size,&c->size,sizeof(c->size)))) {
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
#ifdef PICO_LOCAL
        ssize_t n=send(fd,output[p]+c->head,len,0);
#else
        ssize_t n=send(fd,output[p]+c->head,len,MSG_NOSIGNAL);
#endif
        if (n<0 && retry()) return;
#ifdef PICO_LOCAL
        if (n<=0) { detach(p); return; }
        len=(size_t)n;
#else
        if (n!=(ssize_t)len) { detach(p); return; }
#endif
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
        if (!peers[p].behind && peers[p].queued<=OUTPUT-PTY_READ-VIEW_NOTICE) return true;
        connected=true;
    }
    return !connected;
}

/* Send before parsing the recovery mirror. Each ready reader can proceed
 * independently. Never overtake a queued snapshot or a deferred viewport. */
static void broadcast(struct session *s,const unsigned char *data,unsigned len) {
    bool splice=false;
    for (int p=0;p<PEERS;p++) {
        struct peer *c=&peers[p];
        if (c->slot!=s-sessions || c->behind) continue;
        if (c->skip_tail || c->pending_view) { splice=true; continue; }
        unsigned sent=0;
        if (!c->queued) {
            ssize_t n=send(c->fd,data,len,0);
            if (n>0) sent=(unsigned)n;
        }
        if (sent<len) queue_bytes(p,data+sent,len-sent);
    }

    if (s->vt) ghostty_terminal_vt_write(s->vt,data,len);
    unsigned boundary=(unsigned)remember(&s->history,data,len);
    if (!splice) return;
    for (int p=0;p<PEERS;p++) {
        struct peer *c=&peers[p];
        if (c->slot!=s-sessions || c->behind || (!c->skip_tail && !c->pending_view)) continue;
        // Existing readers receive the complete packet. A fresh snapshot
        // has no APC introducer, so only that peer discards the orphan tail.
        if (!c->skip_tail && boundary) queue_bytes(p,data,boundary);
        if (boundary==len && incomplete(&s->history)) continue;
        c->skip_tail=false;
        if (c->pending_view) {
            c->pending_view=false;
            viewport(s,p);
        }
        if (boundary<len) queue_bytes(p,data+boundary,len-boundary);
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
    if ((events&(POLLIN|POLLHUP|POLLERR|POLLNVAL)) && can_read(s-sessions)) {
        // One bounded read per turn. Input frames and queued sends retain
        // their 16 KiB protocol limit, independent of the PTY fairness budget.
        unsigned char data[PTY_READ];
        ssize_t n=read(s->fd,data,sizeof(data));
        if (n>0) {
            broadcast(s,data,(unsigned)n);
            s->activity=time(NULL);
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

static int dispatch(int fd) {
#ifdef PICO_LOCAL
    long long idle_since=0;
#endif
    on(SIGPIPE,SIG_IGN); on(SIGINT,stop); on(SIGTERM,stop); on(SIGHUP,stop);
    on(SIGCHLD,child_signal);
#ifdef __linux__
    prctl(PR_SET_CHILD_SUBREAPER,1,0,0,0);
#endif
    for (int i=0;i<PEERS;i++) peers[i]=(struct peer){.fd=-1,.slot=-1};
    unsigned turn=0;
    while (!stopping) {
        if (child_exited) { child_exited=0; reap(); }
        struct pollfd fds[WATCHES]={
            [LISTENER]={fd,POLLIN,0}, [WAKE]={wake_pipe[0],POLLIN,0}
        };
        long long ts=now(),deadline=0;
        for (int p=0;p<PEERS;p++) {
            struct peer *c=&peers[p];
            int slot=c->slot;
            if (slot<0 && c->fd>=0) {
                if (ts>=c->deadline) detach(p);
                else due(&deadline,c->deadline);
            }
            short events=(slot==-1 || (slot>=0 && !sessions[slot].inlen))?POLLIN:0;
            if (c->queued || c->behind) events|=POLLOUT;
            fds[VIEWERS+p]=(struct pollfd){c->fd,events,0};
        }
        for (int i=0;i<SLOTS;i++) {
#ifndef PICO_LOCAL
            if (tickets[i].secret) {
                if (ts>=tickets[i].expires) forget(&tickets[i]);
                else due(&deadline,tickets[i].expires);
            }
#endif
            struct session *s=&sessions[i];
            if (s->pid && s->fd<0 && s->terminate) {
                if (ts>=s->terminate) { kill(s->pid,SIGKILL); s->terminate=0; }
                else due(&deadline,s->terminate);
            }
            short events=(active(s) && can_read(i)?POLLIN:0)|(s->inlen?POLLOUT:0);
            fds[PTYS+i]=(struct pollfd){s->pid && events?s->fd:-1,events,0};
        }
#ifdef PICO_LOCAL
        bool idle=true;
        for (int p=0;p<PEERS && idle;p++) idle=peers[p].fd<0;
        for (int i=0;i<SLOTS && idle;i++) idle=!sessions[i].pid;
        if (!idle) idle_since=0;
        else {
            if (!idle_since) idle_since=ts;
            if (ts-idle_since>=60000) return 0;
            due(&deadline,idle_since+60000);
        }
#endif
        if (wait_ready(fds,deadline?(int)(deadline-ts):-1)<0) {
            if (errno==EINTR) continue;
            perror("pico: waiting for terminal events");
            return 1;
        }
        if (fds[WAKE].revents) drain_wakeup();
        turn=(turn+1)%PEERS;
        for (int j=0;j<PEERS;j++) {
            int p=(turn+j)%PEERS;
            struct pollfd *ev=&fds[VIEWERS+p];
            if (ev->revents && ev->fd==peers[p].fd) peer_event(p,ev->revents);
        }
        for (int i=0;i<SLOTS;i++) {
            struct pollfd *ev=&fds[PTYS+i];
            if (ev->revents && ev->fd==sessions[i].fd) pty_event(&sessions[i],ev->revents);
        }
        if (fds[LISTENER].revents&POLLIN) {
#ifdef PICO_LOCAL
            int c=nonblocking(accept(fd,NULL,NULL));
#else
            int c=accept4(fd,NULL,NULL,SOCK_CLOEXEC|SOCK_NONBLOCK);
#endif
            if (c<0) continue;
            int p=0;
            while (p<PEERS && peers[p].fd>=0) p++;
            if (p==PEERS || !same_user(c)) close(c);
            else peers[p]=(struct peer){.fd=c,.slot=-1,.deadline=now()+3000};
        }
    }
    return 0;
}

static int serve_loop(int fd) {
    if (!open_wakeup()) { perror("pico: signal pipe"); return 1; }
#ifdef __linux__
    epfd=epoll_create1(EPOLL_CLOEXEC);
    if (epfd<0) { perror("pico: epoll_create1"); close_wakeup(); return 1; }
#endif
    int result=dispatch(fd);
    for (int i=0;i<SLOTS;i++) if (active(&sessions[i])) close_session(&sessions[i]);
#ifndef PICO_LOCAL
    for (int i=0;i<SLOTS;i++) forget(&tickets[i]);
#endif
#ifdef __linux__
    close(epfd);
#endif
    close_wakeup();
    return result;
}

#ifndef PICO_LOCAL
static int serve(void) {
    int fd=socket(AF_UNIX,SOCK_SEQPACKET|SOCK_CLOEXEC|SOCK_NONBLOCK,0);
    if (fd<0 || bind(fd,(void*)&addr,sizeof(addr)) || chmod(addr.sun_path,0600) || listen(fd,PEERS)) return 1;
    int result=serve_loop(fd);
    close(fd); unlink(addr.sun_path);
    return result;
}
#endif
