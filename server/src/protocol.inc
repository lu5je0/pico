/* The remote Linux SOCK_SEQPACKET frames consist of a command
 * byte, a 32-byte lowercase hex session id for A/R/E/J, and native winsize for A/R/J/W.
 * R resumes an existing session only. A creates a session if absent.
 * B appends the ID of a live source. Only the daemon supplies its route and working directory.
 * J appends a fixed-size destination and only creates new SSH sessions.
 * Y probes resize notifications, M input modes, F control-frame boundaries.
 * A/R/J accept an optional trailing byte 1
 * for per-client viewport OSC. Classic clients receive the original stream.
 * On hosts advertising O, A/J may instead end in 2 and the creator's
 * hex-encoded display name. Q+2 opts into this extra field. Q+1 stays
 * byte-compatible with clients which reject unknown JSON fields.
 * After 'K' the server sends terminal output; client packets are D+bytes or W.
 * I lists sessions, Q returns JSON metadata, T+prefix stops a unique match,
 * X stops all sessions. P stages a jump password after V checks support.
 * U is reserved for the verified askpass child of a pending SSH process.
 * The desktop stream variant supports A/R/E/I/Q/T/X only. A and R require
 * the viewport flag, followed only for A by the absolute working directory.
 * Neither server executes command strings supplied over the socket. */
#ifndef PICO_LOCAL
static void reply(int p,char code) {
    if (send(peers[p].fd,&code,1,MSG_NOSIGNAL)!=1 || code!='K' || peers[p].slot<0)
        detach(p);
}
#endif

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

#ifndef PICO_LOCAL
static bool valid_origin(const char *hex,size_t n) {
    if (!n || n>ORIGIN_HEX || n%2) return false;
    for (size_t i=0;i<n;i++)
        if (!((hex[i]>='0' && hex[i]<='9') || (hex[i]>='a' && hex[i]<='f'))) return false;
    return true;
}
#endif

static void list_sessions(int p,bool json,bool origins) {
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
                       "\"host\":\"%s\",\"user\":\"%s\",\"port\":%d,\"last_activity\":%lld%s%s%s}",
                       first?"":",",IDLEN,s->id,(long)s->pid,count,(unsigned)ws.ws_row,
                       (unsigned)ws.ws_col,s->to.host,s->to.user,atoi(s->to.port),(long long)s->activity,
                       origins?",\"origin_hex\":\"":"",origins?s->origin:"",origins?"\"":"");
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
#ifdef PICO_LOCAL
    finish_response(p,buf,(unsigned)len);
#else
    send(peers[p].fd,buf,len,MSG_NOSIGNAL);
    detach(p);
#endif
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
#ifndef PICO_LOCAL
    // Z is never attached to the PTY. Only an existing jump session
    // can supply a destination. The peer is the same authenticated uid.
    if (buf[0]=='Z' && n==1+IDLEN && valid_prefix(buf+1,IDLEN)) {
        for (int i=0;i<SLOTS;i++) {
            struct session *s=&sessions[i];
            if (!active(s) || s->exited || !s->to.host[0] || !s->master[0] ||
                memcmp(s->id,buf+1,IDLEN)) continue;
            char response[1+sizeof(s->master)]={'K'};
            size_t length=strlen(s->master);
            memcpy(response+1,s->master,length);
            send(peers[p].fd,response,1+length,MSG_NOSIGNAL);
            detach(p);
            return;
        }
        reply(p,'N'); return;
    }
    if (buf[0]=='U') { askpass_request(p,buf+1,n-1); return; }
    if (n==1 && (buf[0]=='S' || buf[0]=='C' || buf[0]=='V' || buf[0]=='Y' || buf[0]=='M' || buf[0]=='F' || buf[0]=='H' || buf[0]=='O' || buf[0]=='G')) {
        reply(p,'K'); return;
    }
#endif
    if (n==1 && buf[0]=='I') { list_sessions(p,false,false); return; }
    if (buf[0]=='Q' && (n==1 || (n==2 && (buf[1]==1 || buf[1]==2)))) {
        list_sessions(p,true,n==2 && buf[1]==2); return;
    }
    if (buf[0]=='T') { stop_session(p,buf+1,n-1); return; }
    if (n==1 && buf[0]=='X') {
        for (int i=0;i<SLOTS;i++) {
#ifndef PICO_LOCAL
            forget(&tickets[i]);
#endif
            if (active(&sessions[i])) close_session(&sessions[i]);
        }
        reply(p,'K'); return;
    }
#ifdef PICO_LOCAL
    bool end=buf[0]=='E',resume=buf[0]=='R',jump=false;
    const char *cwd=NULL;
    const size_t header=1+IDLEN+sizeof(struct winsize)+1;
    if (end ? n!=1+IDLEN : ((size_t)n<header || (unsigned char)buf[header-1]>1)) {
        reply(p,'E'); return;
    }
    bool notify=!end && buf[header-1]==1;
    if (buf[0]=='A') {
        size_t len=(size_t)n-header;
        cwd=buf+header;
        if (!len || len>=PATH_MAX || cwd[0]!='/' || memchr(cwd,0,len)) {
            reply(p,'E'); return;
        }
    } else if (!end && (!resume || (size_t)n!=header)) { reply(p,'E'); return; }
    if (!valid_prefix(buf+1,IDLEN)) { reply(p,'E'); return; }
#else
    bool end=buf[0]=='E',resume=buf[0]=='R',jump=buf[0]=='J',split=buf[0]=='B';
    struct destination to;
    size_t expected=1+IDLEN+(end ? 0 : sizeof(struct winsize))+(jump ? sizeof(to) : split ? IDLEN : 0);
    // The client requests this extension only after the G capability probe.
    peers[p].group_resize=!end && (size_t)n>expected && (buf[expected]==5 || buf[expected]==6);
    int kind=(size_t)n>expected ? buf[expected]-(peers[p].group_resize?4:0) : 0;
    size_t origin=0;
    if ((buf[0]=='A' || jump || split) && (size_t)n>expected+1 && kind==2) {
        origin=(size_t)n-expected-1;
        if (!valid_origin(buf+expected+1,origin)) { reply(p,'E'); return; }
    }
    bool notify=origin || (!end && (size_t)n==expected+1 && kind==1);
    if ((!end && !resume && !jump && !split && buf[0]!='A') || (size_t)n!=expected+notify+origin ||
        !valid_prefix(buf+1,IDLEN)) { reply(p,'E'); return; }
#endif
    struct winsize ws={0};
    if (!end) {
        memcpy(&ws,buf+1+IDLEN,sizeof(ws));
        if (!ws.ws_row || !ws.ws_col) { reply(p,'E'); return; }
    }
#ifndef PICO_LOCAL
    if (jump) {
        memcpy(&to,buf+1+IDLEN+sizeof(ws),sizeof(to));
        if (!valid_destination(&to)) { reply(p,'E'); return; }
    }
#endif
    int match=-1,free_slot=-1;
    for (int i=0;i<SLOTS;i++) {
        if (!sessions[i].pid) free_slot=i;
        else if (!memcmp(sessions[i].id,buf+1,IDLEN)) match=i;
    }
#ifndef PICO_LOCAL
    struct session *parent=NULL;
    if (split) {
        const char *source=buf+1+IDLEN+sizeof(ws);
        if (match>=0 || !valid_prefix(source,IDLEN)) { reply(p,'E'); return; }
        for (int i=0;i<SLOTS;i++) {
            struct session *s=&sessions[i];
            if (active(s) && !s->exited && !memcmp(s->id,source,IDLEN)) { parent=s; break; }
        }
        if (!parent) { reply(p,'N'); return; }
        if (parent->to.host[0]) { to=parent->to; jump=true; }
    }
#endif
    if (end) {
#ifndef PICO_LOCAL
        forget(lookup_ticket(buf+1));
#endif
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
#ifdef PICO_LOCAL
        if (!start_session(&sessions[match],buf+1,&ws,cwd)) { reply(p,'E'); return; }
#else
        if (!start_session(&sessions[match],buf+1,&ws,jump?&to:NULL,parent)) { reply(p,'E'); return; }
        // Only a newly created PTY has an origin. Resume never changes it.
        if (origin) memcpy(sessions[match].origin,buf+expected+1,origin);
        sessions[match].origin[origin]=0;
#endif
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
