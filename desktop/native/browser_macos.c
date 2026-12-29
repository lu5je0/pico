// Local Kitty file transport. Only the foreground browser and its paired
// renderer may supply images. libproc checks metadata, never process memory.
#include <libproc.h>
#include <mach/vm_prot.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

static uint64_t started(int pid) {
    struct proc_bsdinfo p;
    if (pid <= 1 || proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &p, sizeof p) != sizeof p ||
        p.pbi_uid != geteuid() || p.pbi_ruid != geteuid()) return 0;
    return p.pbi_start_tvsec * 1000000 + p.pbi_start_tvusec;
}

static bool holds_tty(int pid, int fd, const char *name) {
    struct vnode_fdinfowithpath info;
    return proc_pidfdinfo(pid, fd, PROC_PIDFDVNODEPATHINFO, &info, sizeof info) == sizeof info &&
        S_ISCHR(info.pvip.vip_vi.vi_stat.vst_mode) && !strcmp(info.pvip.vip_path, name);
}

static bool same_browser(int cli, int daemon) {
    char a[PROC_PIDPATHINFO_MAXSIZE], b[PROC_PIDPATHINFO_MAXSIZE];
    static const char suffix[] = "/electron/terminal-browser.app/Contents/MacOS/terminal-browser";
    if (cli == daemon || proc_pidpath(cli, a, sizeof a) <= 0 ||
        proc_pidpath(daemon, b, sizeof b) <= 0 || strcmp(a, b)) return false;
    size_t n = strlen(a);
    return n >= sizeof suffix && !strcmp(a + n - (sizeof suffix - 1), suffix);
}

// tcgetpgrp returns a job ID. The group leader can be a launcher shell,
// even though the browser itself owns both ends of the terminal job.
int pico_browser_cli(int master, int daemon) {
    pid_t group = tcgetpgrp(master), jobs[64];
    char name[128] = {0};
    if (group <= 1 || !started(daemon) || ioctl(master, TIOCPTYGNAME, name)) return -1;
    int bytes = proc_listpids(PROC_PGRP_ONLY, (uint32_t)group, jobs, sizeof jobs);
    for (int i = 0; i < bytes / (int)sizeof(*jobs); i++) {
        pid_t pid = jobs[i];
        if (pid > 1 && same_browser(pid, daemon) &&
            holds_tty(pid, 0, name) && holds_tty(pid, 1, name)) return pid;
    }
    return -1;
}

// Cache the matching slave descriptor, but recheck it and both process
// lifetimes on each packet. A daemon can serve multiple terminal tabs.
int pico_browser_owner(int master, int cli, int daemon, int fd, uint64_t times[2]) {
    char name[128] = {0};
    uint64_t a = started(cli), b = started(daemon);
    pid_t group = tcgetpgrp(master);
    if (!a || !b || group <= 1 || getpgid(cli) != group ||
        ioctl(master, TIOCPTYGNAME, name) || !holds_tty(cli, 0, name) ||
        !holds_tty(cli, 1, name) || !same_browser(cli, daemon)) return -1;
    if (fd >= 0) {
        return times[0] == a && times[1] == b && holds_tty(daemon, fd, name) ? fd : -1;
    }
    struct proc_fdinfo fds[2048];
    int n = proc_pidinfo(daemon, PROC_PIDLISTFDS, 0, fds, sizeof fds);
    for (int i = 0; i < n / (int)sizeof(*fds); i++) {
        if (fds[i].proc_fdtype == PROX_FDTYPE_VNODE && holds_tty(daemon, fds[i].proc_fd, name)) {
            times[0] = a;
            times[1] = b;
            return fds[i].proc_fd;
        }
    }
    return -1;
}

// Only advertise file frames if we can perform the same libproc query
// required for the first ring slot. The probe itself need not be mapped.
bool pico_browser_can_inspect(int pid) {
    struct proc_regionwithpathinfo r;
    return proc_pidinfo(pid, PROC_PIDREGIONPATHINFO, 0, &r, sizeof r) == sizeof r;
}

// The daemon closes the fd after mmap. Validate the writable file mapping
// when pinning a new ring slot. No region scan is needed for a cached inode.
bool pico_browser_mapped(int pid, int fd) {
    struct stat st;
    if (fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size <= 0) return false;
    uint64_t address = 0;
    struct proc_regionwithpathinfo r;
    for (int i = 0; i < 32768; ++i) {
        if (proc_pidinfo(pid, PROC_PIDREGIONPATHINFO, address, &r, sizeof r) != sizeof r)
            return false;
        const struct proc_regioninfo *m = &r.prp_prinfo;
        const struct vinfo_stat *v = &r.prp_vip.vip_vi.vi_stat;
        if (v->vst_ino == st.st_ino && v->vst_dev == (uint32_t)st.st_dev &&
            m->pri_offset == 0 && m->pri_size >= (uint64_t)st.st_size &&
            (m->pri_protection & VM_PROT_WRITE)) return true;
        uint64_t next = m->pri_address + m->pri_size;
        if (next <= address) return false;
        address = next;
    }
    return false;
}
