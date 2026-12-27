/* Desktop transport. Only requests are framed: network-order u32 length
 * followed by the command. Replies and live output are an ordinary stream. */
_Static_assert(sizeof(struct winsize)==8,"local PTY protocol requires four u16s");
enum { FRAME_HEADER=4, FRAME_LIMIT=1+BLOCK };
static char frames[PEERS][FRAME_HEADER+FRAME_LIMIT+1];

static int nonblocking(int fd) {
    if (fd>=0 && (fcntl(fd,F_SETFD,FD_CLOEXEC) || fcntl(fd,F_SETFL,O_NONBLOCK))) {
        close(fd);
        return -1;
    }
    return fd;
}

/* Consume exactly one request, leaving coalesced messages in the socket
 * until the session has drained any outstanding PTY input. */
static ssize_t read_frame(int p) {
    struct peer *c=&peers[p];
    char *frame=frames[p];
    for (;;) {
        unsigned need=FRAME_HEADER;
        if (c->received>=FRAME_HEADER) {
            uint32_t len;
            memcpy(&len,frame,sizeof(len));
            len=ntohl(len);
            if (!len || len>FRAME_LIMIT) return 0;
            need+=len;
            if (c->received==need) {
                c->received=0;
                frame[need]=0; // NUL terminator for A's working directory
                return len;
            }
        }
        ssize_t n=recv(c->fd,frame+c->received,need-c->received,0);
        if (n<=0) return n;
        c->received+=(unsigned)n;
    }
}

/* List/error responses can be larger than a partial stream send. */
static void finish_response(int p,const char *data,unsigned len) {
    queue_bytes(p,(const unsigned char *)data,len);
    peers[p].slot=DRAINING;
    peers[p].deadline=now()+3000;
}

static void reply(int p,char code) {
    struct peer *c=&peers[p];
    if (code!='K' || c->slot<0) {
        finish_response(p,&code,1);
        return;
    }
    /* A single byte on a fresh socket always precedes the queued viewport.
     * Linux terminal-browser uses the master for foreground PTY checks.
     * Plain read(2) clients automatically discard the ancillary descriptor. */
    struct iovec iov={.iov_base=&code,.iov_len=1};
    struct msghdr msg={.msg_iov=&iov,.msg_iovlen=1};
#ifdef __linux__
    union { struct cmsghdr align; unsigned char data[CMSG_SPACE(sizeof(int))]; } control={0};
    msg.msg_control=control.data;
    msg.msg_controllen=sizeof(control.data);
    struct cmsghdr *hdr=CMSG_FIRSTHDR(&msg);
    hdr->cmsg_level=SOL_SOCKET;
    hdr->cmsg_type=SCM_RIGHTS;
    hdr->cmsg_len=CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(hdr),&sessions[c->slot].fd,sizeof(int));
#endif
    if (sendmsg(c->fd,&msg,0)!=1) detach(p);
}
