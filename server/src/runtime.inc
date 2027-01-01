/* Process signals, command-line validation and same-UID Unix sockets. */
static void stop(int sig) { (void)sig; stopping=1; wake_dispatcher(); }
#ifndef PICO_LOCAL
static void winch(int sig) { (void)sig; resized=1; wake_dispatcher(); }
#endif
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

#ifndef PICO_LOCAL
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
#endif

static bool same_user(int fd) {
#ifdef __APPLE__
    uid_t uid;
    gid_t gid;
    return !getpeereid(fd,&uid,&gid) && uid==getuid();
#else
    struct ucred cr;
    socklen_t len=sizeof(cr);
    return !getsockopt(fd,SOL_SOCKET,SO_PEERCRED,&cr,&len) && len==sizeof(cr) && cr.uid==getuid();
#endif
}

#ifndef PICO_LOCAL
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
#endif
