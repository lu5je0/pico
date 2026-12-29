/* PTY lifetime, login shell and SSH child, ownership and window size. */
static unsigned clients(int slot) {
    unsigned count=0;
    for (int p=0;p<PEERS;p++) if (peers[p].slot==slot) count++;
    return count;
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
#ifndef PICO_LOCAL
    forget(lookup_ticket(s->id));
#endif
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
#ifndef PICO_LOCAL
            forget(lookup_ticket(s->id));
#endif
            s->exited=true;
            if (s->fd<0) memset(s,0,sizeof(*s));
        }
    }
}

#ifdef PICO_LOCAL
static void exec_child(const char *cwd,const char *id) {
#else
static void exec_child(struct destination *to,struct ticket *ticket) {
#endif
    const char *shell=getenv("SHELL"), *home=getenv("HOME");
    struct passwd pw,*found=NULL;
    char storage[16384],arg[256];
    if (!getpwuid_r(getuid(),&pw,storage,sizeof(storage),&found) && found) {
        if (!shell || *shell!='/') shell=pw.pw_shell;
        if (!home || *home!='/') home=pw.pw_dir;
    }
#ifdef PICO_LOCAL
    if (chdir(cwd) || setenv("PWD",cwd,1)) _exit(126);
    /* The desktop rebinds this pane's socket when it resumes the PTY. */
    char endpoint[sizeof(addr.sun_path)];
    int n=snprintf(endpoint,sizeof(endpoint),"%s/%.*s",control_directory,IDLEN,id);
    if (n>0 && (size_t)n<sizeof(endpoint))
        setenv("PICO_LISTEN_ON",endpoint,1);
    unsetenv("SSH_TTY"); unsetenv("LINES"); unsetenv("COLUMNS");
#ifdef __APPLE__
    setenv("LANG","en_US.UTF-8",0);
#endif
#else
    if (home && *home=='/') { if (chdir(home)) _exit(126); }
    const char *tty=ttyname(0);
    if (tty) setenv("SSH_TTY",tty,1);
    /* The daemon's private socket mask is not a shell preference. */
    umask(0022);
#endif
    setenv("TERM","xterm-256color",1);
    setenv("COLORTERM","truecolor",1);
    setenv("TERM_PROGRAM","pico",1);
#ifndef PICO_LOCAL
    unsetenv("TERM_PROGRAM_VERSION");
#endif
    unsetenv("LISTEN_PID"); unsetenv("LISTEN_FDS"); unsetenv("NOTIFY_SOCKET");
    on(SIGPIPE,SIG_DFL); on(SIGINT,SIG_DFL); on(SIGTERM,SIG_DFL); on(SIGHUP,SIG_DFL);
#ifndef PICO_LOCAL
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
                          "-oSendEnv=TERM_PROGRAM","-p",to->port,"-l",to->user,"--",to->host,NULL};
            fexecve(ticket->executable,args,environ);
            _exit(127);
        }
        char *args[]={"ssh","-tt","-oStrictHostKeyChecking=ask","-oForwardAgent=no",
                      "-oClearAllForwardings=yes","-oServerAliveInterval=30",
                      "-oSendEnv=TERM_PROGRAM","-p",to->port,"-l",to->user,"--",to->host,NULL};
        /* Only use identities on the gateway and prompt on the persistent PTY. */
        unsetenv("SSH_AUTH_SOCK");
        setenv("SSH_ASKPASS_REQUIRE","never",1);
        execvp(args[0],args);
        perror("pico: unable to start ssh on the gateway");
        _exit(127);
    }
#endif
    if (!shell || *shell!='/' || access(shell,X_OK)) shell="/bin/sh";
    if (setenv("SHELL",shell,1)) _exit(126);
    shell=getenv("SHELL");
    snprintf(arg,sizeof(arg),"-%s",strrchr(shell,'/')+1);
    execl(shell,arg,(char*)NULL);
    _exit(127);
}

#ifdef PICO_LOCAL
static bool start_session(struct session *s,const char *id,struct winsize *ws,const char *cwd) {
    int master;
    pid_t pid=forkpty(&master,NULL,NULL,ws);
    if (!pid) exec_child(cwd,id);
    if (pid<0) return false;
#else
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
#endif
    memset(s,0,sizeof(*s));
    memcpy(s->id,id,IDLEN);
    s->pid=pid; s->fd=master; s->owner=-1; s->activity=time(NULL);
#ifndef PICO_LOCAL
    if (to) s->to=*to;
#endif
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
