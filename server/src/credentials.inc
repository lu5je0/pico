/* Keep the entire one-shot password path together, from the non-PTY client
 * to the verified OpenSSH askpass helper. PTY I/O never uses these buffers. */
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
