/* The nonblocking pipe also wakes a wait when a signal arrives between
 * checking the stop / child flags and entering epoll_wait or poll. */
enum { LISTENER=0, VIEWERS=1, PTYS=VIEWERS+PEERS, WAKE=PTYS+SLOTS, WATCHES=WAKE+1 };
static int wake_pipe[2];
static volatile sig_atomic_t wake_fd=-1, child_exited;

static bool open_wakeup(void) {
#ifdef __linux__
    if (pipe2(wake_pipe,O_NONBLOCK|O_CLOEXEC)) return false;
#else
    if (pipe(wake_pipe)) return false;
    for (int i=0;i<2;i++) if (fcntl(wake_pipe[i],F_SETFD,FD_CLOEXEC) ||
            fcntl(wake_pipe[i],F_SETFL,O_NONBLOCK)) {
        int saved=errno;
        close(wake_pipe[0]); close(wake_pipe[1]);
        errno=saved;
        return false;
    }
#endif
    wake_fd=wake_pipe[1];
    return true;
}

static void close_wakeup(void) {
    wake_fd=-1;
    close(wake_pipe[0]); close(wake_pipe[1]);
}

static void wake_dispatcher(void) {
    int saved=errno;
    // EAGAIN means a notification is already pending.
    while (wake_fd>=0 && write(wake_fd,".",1)<0 && errno==EINTR) {}
    errno=saved;
}

static void drain_wakeup(void) {
    char bytes[256];
    while (read(wake_pipe[0],bytes,sizeof(bytes))>0) {}
}

static void child_signal(int sig) {
    (void)sig;
    child_exited=1;
    wake_dispatcher();
}

#ifdef __linux__
static int epfd;
static struct pollfd watches[WATCHES];

static void unwatch(int index) {
    struct pollfd *w=&watches[index];
    // Local clients may hold an SCM_RIGHTS duplicate of the PTY master.
    // Removing the watch before close also prevents fd reuse across turns.
    if (w->events) epoll_ctl(epfd,EPOLL_CTL_DEL,w->fd,NULL);
    w->events=0;
}

static int wait_ready(struct pollfd *fds,int timeout) {
    for (int i=0;i<WATCHES;i++) {
        struct pollfd *w=&watches[i];
        short events=fds[i].fd<0?0:fds[i].events;
        if (events==w->events && (!events || fds[i].fd==w->fd)) continue;
        if (!events) { unwatch(i); continue; }
        struct epoll_event ev={.data.u32=(unsigned)i};
        if (events&POLLIN) ev.events|=EPOLLIN;
        if (events&POLLOUT) ev.events|=EPOLLOUT;
        if (epoll_ctl(epfd,w->events?EPOLL_CTL_MOD:EPOLL_CTL_ADD,fds[i].fd,&ev)) return -1;
        *w=fds[i];
    }
    struct epoll_event ready[WATCHES];
    int count=epoll_wait(epfd,ready,WATCHES,timeout);
    for (int i=0;i<count;i++) {
        unsigned e=ready[i].events;
        fds[ready[i].data.u32].revents=(e&EPOLLIN?POLLIN:0)|(e&EPOLLOUT?POLLOUT:0)|
                                      (e&EPOLLHUP?POLLHUP:0)|(e&EPOLLERR?POLLERR:0);
    }
    return count;
}
#else
static void unwatch(int index) { (void)index; }
static int wait_ready(struct pollfd *fds,int timeout) {
    return poll(fds,WATCHES,timeout);
}
#endif

static void due(long long *deadline,long long at) {
    if (!*deadline || at<*deadline) *deadline=at;
}
