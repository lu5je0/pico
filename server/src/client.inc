/* Raw outer PTY, window change forwarding and SOCK_SEQPACKET requests. */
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
        struct pollfd fds[3]={{0,POLLIN,0},{sock,POLLIN,0},{wake_pipe[0],POLLIN,0}};
        int rc=poll(fds,3,-1);
        if (rc<0) { if (errno==EINTR) continue; return 1; }
        if (fds[2].revents) drain_wakeup();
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

static int client_with_parent(char op,const char *id,const struct destination *to,const char *parent);
static int client(char op,const char *id,const struct destination *to) {
    return client_with_parent(op,id,to,NULL);
}

static int client_with_parent(char op,const char *id,const struct destination *to,const char *parent) {
    // The installer locks the same directory while checking for an idle
    // daemon. Release the shared lock on acknowledgement, before PTY I/O.
    int guard=-1;
    if (op=='A' || op=='J' || op=='B') {
        const char *home=getenv("HOME");
        char path[PATH_MAX];
        if (home && *home=='/' && snprintf(path,sizeof(path),"%s/.local/bin",home)<(int)sizeof(path)) {
            guard=open(path,O_RDONLY|O_DIRECTORY|O_CLOEXEC);
            if ((guard<0 && errno!=ENOENT) || (guard>=0 && flock(guard,LOCK_SH))) return 1;
        }
    }
    int fd=connect_daemon();
    if (fd<0) return 1;
    char command[1+IDLEN+sizeof(struct winsize)+sizeof(*to)+1+ORIGIN_HEX]={op}, response[LIST_SIZE];
    size_t len=1;
    if (id) { size_t size=strlen(id); memcpy(command+1,id,size); len+=size; }
    struct termios cooked,raw;
    bool terminal=op=='A' || op=='R' || op=='J' || op=='B', listing=op=='I' || op=='Q';
    if (terminal) {
        on(SIGINT,stop); on(SIGTERM,stop); on(SIGHUP,stop); on(SIGWINCH,winch);
        if (tcgetattr(0,&cooked) || !get_size(command+len)) return 1;
        if (!open_wakeup()) return 1;
        raw=cooked; cfmakeraw(&raw);
        if (tcsetattr(0,TCSANOW,&raw)) return 1;
        len+=sizeof(struct winsize);
    }
    if (op=='J') { memcpy(command+len,to,sizeof(*to)); len+=sizeof(*to); }
    if (op=='B') { memcpy(command+len,parent,IDLEN); len+=IDLEN; }
    // One capability check before opting in. A new binary may still be
    // talking to a 1.3.0 daemon while an in-place upgrade is pending.
    const char *preview=getenv("PAWSSH_VIEWPORT");
    if (terminal && preview && !strcmp(preview,"1")) {
        const char *group=getenv("PICO_GROUP_RESIZE");
        int feature=group && !strcmp(group,"1") && !client('G',NULL,NULL) ? 4 : 0;
        const char *label=getenv("PICO_ORIGIN");
        if (op!='R' && label && valid_origin(label,strlen(label)) && !client('O',NULL,NULL)) {
            command[len++]=2+feature;
            memcpy(command+len,label,strlen(label));
            len+=strlen(label);
        } else if (!client('Y',NULL,NULL)) command[len++]=1+feature;
    }
    // Require the complete sharing protocol, not an older experimental
    // daemon which can list sessions but cannot prepare a jump password.
    if (op=='Q') command[len++]=(getenv("PICO_ORIGINS") && !client('O',NULL,NULL))?2:1;
    int result=1;
    if (send(fd,command,len,MSG_NOSIGNAL)==(ssize_t)len) {
        ssize_t n=recv(fd,response,sizeof(response),MSG_TRUNC);
        if (guard>=0) close(guard);
        if (op=='Z' && n>1 && n<=(ssize_t)sizeof(addr.sun_path) && response[0]=='K' && response[1]=='/') {
            response[n]=0;
            close(fd);
            // Consume the authenticated master only. Never dial another host.
            execlp("ssh","ssh","-F","/dev/null","-S",response+1,"-oControlMaster=no",
                   "-oProxyCommand=false","-oBatchMode=yes","-T","-s","--","pico","sftp",(char*)NULL);
            return 1;
        }
        if (n>1 && n<=(ssize_t)sizeof(response) && listing && response[0]=='K') {
            if (fwrite(response+1,1,n-1,stdout)==(size_t)n-1 && !fflush(stdout)) result=0;
        } else if (n==1 && response[0]=='K' && !listing) {
            struct timeval limit={0}; setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&limit,sizeof(limit));
            result=terminal?proxy(fd):0;
        } else if (n==1 && response[0]=='B') {
            fputs("pico: session already attached or closing\r\n",stderr); result=2;
        } else if (n==1 && response[0]=='L') fputs("pico: session limit reached\r\n",stderr);
        else if (n==1 && response[0]=='M') fputs("Ambiguous session prefix. Use a longer ID.\n",stderr);
        else if (n==1 && response[0]=='N') {
            fputs("No matching session.\r\n",stderr); result=4;
        } else if (n==1 && response[0]=='E' && op=='J')
            fputs("pico: jump rejected. After upgrading the gateway, restart pico-server.service to enable jump.\r\n",stderr);
        else if (n==1 && response[0]=='E' && (listing || op=='T' || op=='X' || op=='R'))
            fputs("Command unsupported by the running server. An update takes effect at its next start.\r\n",stderr);
    }
    if (terminal) { close_wakeup(); tcsetattr(0,TCSANOW,&cooked); }
    close(fd);
    return result;
}
