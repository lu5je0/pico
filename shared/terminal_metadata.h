// OSC metadata belongs to the VT. A directory report never chooses the
// transport: callers may use only the absolute path on an existing session.
#pragma once
#include <ghostty/vt.h>
#include <string.h>
enum { PICO_CWD_CAP=4096 };

static inline int pico_hex(unsigned char c) {
    if (c>='0' && c<='9') return c-'0';
    if (c>='a' && c<='f') return c-'a'+10;
    if (c>='A' && c<='F') return c-'A'+10;
    return -1;
}

static inline size_t pico_cwd(GhosttyTerminal vt, char out[PICO_CWD_CAP]) {
    GhosttyString str={0};
    if (!vt || ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_PWD,&str)!=GHOSTTY_SUCCESS ||
        !str.ptr || str.len<8 || str.len>=PICO_CWD_CAP || memcmp(str.ptr,"file://",7)) return 0;
    const unsigned char *p=memchr(str.ptr+7,'/',str.len-7),*end=str.ptr+str.len;
    if (!p) return 0;
    size_t n=0;
    while (p<end) {
        unsigned char c=*p++;
        if (c=='?' || c=='#') return 0;
        if (c=='%') {
            if (end-p<2) return 0;
            int hi=pico_hex(p[0]),lo=pico_hex(p[1]);
            if (hi<0 || lo<0) return 0;
            c=(unsigned char)(hi*16+lo);
            p+=2;
        }
        if (c<32 || c==127) return 0;
        out[n++]=(char)c;
    }
    out[n]=0;
    return n;
}
