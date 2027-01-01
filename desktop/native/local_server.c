/* Entry point for the dedicated desktop server process. Rust owns the
 * private runtime directory and holds the exclusive lock until we return. */
#define PICO_LOCAL 1
static const char *control_directory;
static const char *shell_login;
#include "../../server/src/host.inc"

static bool owned_socket(struct stat *st) {
    return !lstat(addr.sun_path,st) && S_ISSOCK(st->st_mode) && st->st_uid==getuid();
}

static bool remove_socket(const struct stat *original) {
    struct stat current;
    return owned_socket(&current) && current.st_dev==original->st_dev &&
           current.st_ino==original->st_ino && !unlink(addr.sun_path);
}

static bool vacant(void) {
    struct stat st;
    if (lstat(addr.sun_path,&st)) return errno==ENOENT;
    if (!S_ISSOCK(st.st_mode) || st.st_uid!=getuid()) return false;
    /* A busy listener, timeouts and permission errors are not stale sockets. */
    int fd=nonblocking(socket(AF_UNIX,SOCK_STREAM,0));
    if (fd<0) return false;
    bool stale=connect(fd,(void*)&addr,sizeof(addr))<0 && errno==ECONNREFUSED;
    close(fd);
    return stale && remove_socket(&st);
}

int pico_local_serve(const char *socket_path, const char *control_path, const char *login, bool notify) {
    control_directory=control_path;
    shell_login=login;
    if (!socket_path || socket_path[0]!='/' || strlen(socket_path)>=sizeof(addr.sun_path)) return 1;
    strcpy(addr.sun_path,socket_path);
#ifdef __APPLE__
    addr.sun_len=sizeof(addr);
#endif
    if (!vacant()) return 1;
    int fd=nonblocking(socket(AF_UNIX,SOCK_STREAM,0));
    if (fd<0) return 1;
    mode_t previous=umask(0177);
    int rc=bind(fd,(void*)&addr,sizeof(addr));
    umask(previous);
    struct stat bound;
    if (rc || !owned_socket(&bound)) { close(fd); return 1; }
    rc=chmod(addr.sun_path,0600) || listen(fd,PEERS);
    if (!rc && notify) {
        // The launcher supplied a private socket as stdout. Release it
        // before forking any PTY, even if the launcher has already left.
        ssize_t n;
        do { n=write(STDOUT_FILENO,"K",1); } while (n<0 && errno==EINTR);
        rc=n!=1 || dup2(STDERR_FILENO,STDOUT_FILENO)<0;
    }
    if (!rc) rc=serve_loop(fd);
    close(fd);
    remove_socket(&bound);
    return rc;
}
