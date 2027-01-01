/* Linux pico-server. Keep the implementation in one translation unit so
 * Zig can inline the internal functions exactly as in the bundled release. */
#include "host.inc"
#include "client.inc"

static void usage(FILE *out) {
    fputs("pico managed file: pico-server v1\n"
          "Usage: pico-server list [--json] | ls [--json]\n"
          "       pico-server stop PREFIX | stop --all  (keep the service running)\n"
          "       pico-server prepare-jump ID HOST PORT USER  (password via non-tty stdin)\n"
          "       pico-server jump ID HOST PORT USER  (start SSH on this gateway; resume with resume ID)\n"
          "       pico-server sftp ID  (binary subsystem on an active jump session)\n"
          "       pico-server split NEW_ID SOURCE_ID  (new PTY, same connection and directory)\n"
          "       pico-server attach ID | resume ID | end ID | serve | version\n"
          "       pico-server status | color-status | resize-status | modes-status | frames-status | utf8-status\n"
          "ID is 32 lowercase hex digits. PREFIX is a unique 8-32 digit prefix.\n",out);
}

int main(int argc,char **argv) {
    if (argc==2 && getenv("RELAY_ASKPASS_HELPER")) {
        struct rlimit core={0,0};
        if (setrlimit(RLIMIT_CORE,&core)) return 1;
        int dir=runtime(false);
        if (dir<0) return 1;
        int result=askpass(argv[1]);
        close(dir);
        return result;
    }
    if (argc==2 && !strcmp(argv[1],"version")) { puts("pico-server 1.3.14"); return 0; }
    if (argc==2 && (!strcmp(argv[1],"--help") || !strcmp(argv[1],"-h"))) { usage(stdout); return 0; }
    bool serving=argc==2 && !strcmp(argv[1],"serve");
    char op=0;
    const char *id=NULL;
    struct destination to={0};
    if (argc==6 && (!strcmp(argv[1],"jump") || !strcmp(argv[1],"prepare-jump")) && strlen(argv[2])==IDLEN &&
        valid_prefix(argv[2],IDLEN) && destination_args(&to,argv[3],argv[4],argv[5])) {
        op=!strcmp(argv[1],"jump")?'J':'P'; id=argv[2];
    }
    if (argc==4 && !strcmp(argv[1],"split") && strlen(argv[2])==IDLEN && strlen(argv[3])==IDLEN &&
        valid_prefix(argv[2],IDLEN) && valid_prefix(argv[3],IDLEN)) {
        op='B'; id=argv[2];
    }
    if (argc==2 && !strcmp(argv[1],"status")) op='S';
    if (argc==2 && !strcmp(argv[1],"color-status")) op='C';
    if (argc==2 && !strcmp(argv[1],"resize-status")) op='Y';
    if (argc==2 && !strcmp(argv[1],"modes-status")) op='M';
    if (argc==2 && !strcmp(argv[1],"frames-status")) op='F';
    if (argc==2 && !strcmp(argv[1],"utf8-status")) op='H';
    if (argc==2 && (!strcmp(argv[1],"list") || !strcmp(argv[1],"ls"))) op='I';
    if (argc==3) {
        if ((!strcmp(argv[1],"list") || !strcmp(argv[1],"ls")) && !strcmp(argv[2],"--json")) op='Q';
        else if (!strcmp(argv[1],"stop") && !strcmp(argv[2],"--all")) op='X';
        else if (valid_prefix(argv[2],strlen(argv[2]))) {
            id=argv[2];
            if (!strcmp(argv[1],"stop")) op='T';
            if (strlen(id)==IDLEN && !strcmp(argv[1],"attach")) op='A';
            if (strlen(id)==IDLEN && !strcmp(argv[1],"resume")) op='R';
            if (strlen(id)==IDLEN && !strcmp(argv[1],"sftp")) op='Z';
            if (strlen(id)==IDLEN && !strcmp(argv[1],"end")) op='E';
        }
    }
    if (!serving && !op) { usage(stderr); return 64; }
    umask(0077);
    int lock=runtime(serving);
    if (lock<0) {
        if (op=='I' || op=='Q' || op=='T' || op=='X') fputs("pico-server unavailable for this user.\n",stderr);
        return 1;
    }
    // Never transmit credential material to a legacy daemon.
    int rc=serving?serve():op=='B'?client_with_parent(op,id,NULL,argv[3]):op=='P'?(client('V',NULL,NULL) || send_password(id,&to)):client(op,id,&to);
    close(lock);
    return rc;
}
