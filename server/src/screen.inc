/* Passive VT mirror, sanitized history and per-viewer replay queues. */
static bool sgr_param(unsigned char c) {
    return (c>='0' && c<='9') || c==';' || c==':';
}

static void begin_csi(struct history *h) {
    h->skip=CSI;
    h->csi[0]=27; h->csi[1]='['; h->csi_len=2;
}

static void csi_byte(struct history *h,unsigned char c) {
    if (c>=64 && c<=126) {
        h->skip=TEXT;
        if (h->formatted && c=='C' && h->csi_len>=3 && h->csi_len<=6) {
            // The VT formatter emits a forward move for unoccupied cells.
            unsigned spaces=0;
            for (unsigned i=2;i<h->csi_len;i++) {
                if (h->csi[i]<'0' || h->csi[i]>'9') return;
                spaces=spaces*10+h->csi[i]-'0';
            }
            if (spaces>LINE-h->len) { h->overflow=true; return; }
            memset(h->line+h->len,' ',spaces);
            h->len+=spaces;
            return;
        }
        if (c!='m' || !h->csi_len || h->overflow) return;
        h->csi[h->csi_len++]='m';
        if (h->csi_len>LINE-h->len) { h->overflow=true; return; }
        memcpy(h->line+h->len,h->csi,h->csi_len);
        h->len+=h->csi_len;
    } else if (h->csi_len && h->csi_len<SGR_MAX-1 && sgr_param(c)) {
        h->csi[h->csi_len++]=(char)c;
    } else {
        h->csi_len=0; // private, intermediate, invalid or oversized sequence
    }
}

static void backspace(struct history *h) {
    // Skip trailing style changes and erase one UTF-8 character before them.
    unsigned end=h->len;
    while (end>=3 && h->line[end-1]=='m') {
        unsigned i=end-1;
        while (i && sgr_param(h->line[i-1])) i--;
        if (i<2 || h->line[i-1]!='[' || h->line[i-2]!=27) break;
        end=i-2;
    }
    if (!end) return;
    unsigned start=end;
    while (start && ((unsigned char)h->line[--start]&192)==128) {}
    memmove(h->line+start,h->line+end,h->len-end);
    h->len-=end-start;
}

static bool replayable(struct history *h) {
    const char *bad[]={"::TRZSZ:", "#DATA:", "#MD5:", "#CFG:", "#NAME:", "#NUM:", "#SUCC:",
        "#SIZE:", "#ACT:", "#FAIL:", "#fail:", "#EXIT:", NULL};
    if (h->overflow || h->skip==STRING || h->skip==ST) return false;
    // All transfer markers contain '#' or 'Z', even before removing SGR.
    if (!memchr(h->line,'#',h->len) && !memchr(h->line,'Z',h->len)) return true;
    // Ignore styling when matching transfer markers split by an SGR change.
    char plain[LINE+1];
    unsigned len=0;
    for (unsigned i=0;i<h->len;i++) {
        if (h->line[i]!=27) plain[len++]=h->line[i];
        else while (i<h->len && h->line[i]!='m') i++;
    }
    plain[len]=0;
    for (int i=0;bad[i];i++) if (strstr(plain,bad[i])) return false;
    return true;
}

static char pop_history(struct history *h) {
    char c=h->ring[h->off];
    h->off=(h->off+1)%KEEP;
    h->used--;
    return c;
}

static void discard_line(struct history *h) {
    // Skip printable spans in bulk even on styled lines. An SGR may
    // straddle the end of the ring, so consume the sequence separately.
    while (h->used) {
        const char *start=h->ring+h->off;
        unsigned span=h->used<KEEP-h->off?h->used:KEEP-h->off;
        // Bound rescans when a long line changes colour every few bytes.
        if (span>SGR_MAX) span=SGR_MAX;
        const char *end=memchr(start,'\n',span);
        if (end) span=(unsigned)(end-start)+1;
        const char *esc=memchr(start,27,span);
        unsigned skip=esc?(unsigned)(esc-start)+1:span;
        h->off=(h->off+skip)%KEEP;
        h->used-=skip;
        if (!esc) {
            if (end) break;
            continue;
        }
        char seq[SGR_MAX]={27};
        unsigned n=1;
        while (h->used && n<sizeof(seq) && seq[n-1]!='m') seq[n++]=pop_history(h);
        if (seq[n-1]!='m') continue;
        if (n==3 || (seq[2]=='0' && (seq[3]=='m' || seq[3]==';'))) h->carry_len=0;
        if (n==3 || (n==4 && seq[2]=='0')) continue;
        if (h->carry_len+n>CARRY_MAX) h->carry_len=0;
        memcpy(h->carry+h->carry_len,seq,n);
        h->carry_len+=n;
    }
}

static void save_line(struct history *h) {
    bool safe=replayable(h);
    if (safe || h->formatted) {
        if (!safe) h->len=0; // redact the line without shifting the cursor
        unsigned need=h->len+2;
        while (h->used+need+h->carry_len>KEEP) discard_line(h);
        unsigned pos=(h->off+h->used)%KEEP;
        unsigned first=h->len<KEEP-pos?h->len:KEEP-pos;
        memcpy(h->ring+pos,h->line,first);
        if (first<h->len) memcpy(h->ring,h->line+first,h->len-first);
        h->ring[(pos+h->len)%KEEP]='\r';
        h->ring[(pos+h->len+1)%KEEP]='\n';
        h->used+=need;
    }
    h->len=0; h->overflow=false;
}

static bool incomplete(const struct history *h) {
    return h->skip!=TEXT || h->utf!=0;
}

// Check eight bytes at once without alignment or aliasing assumptions.
// For ASCII, subtracting space flags controls and adding one flags DEL.
// A non-ASCII byte itself forces the scalar parser to handle the word.
static size_t ascii_run(const unsigned char *data,size_t limit) {
    size_t n=0;
    const uint64_t ones=UINT64_C(0x0101010101010101);
    while (limit-n>=sizeof(uint64_t)) {
        uint64_t word;
        memcpy(&word,data+n,sizeof(word));
        if ((word | (word-32*ones) | (word+ones)) & (128*ones)) break;
        n+=sizeof(word);
    }
    while (n<limit && (unsigned)(data[n]-32)<95) n++;
    return n;
}

/* PTY reads have no framing. A viewer which missed the start of an escape
 * sequence must wait until that sequence ends before consuming live output.
 * Report the first safe splice point using the same parser as the history;
 * never buffer image data, even if an APC is arbitrarily long. */
static size_t remember(struct history *h,const unsigned char *data,size_t n) {
    size_t boundary=incomplete(h)?n:0;
    for (size_t i=0;i<n;i++) {
        if (boundary==n && !incomplete(h)) boundary=i;
        unsigned char c=data[i];
        if (h->skip==STRING || h->skip==ST) {
            if (c==7 || c==24 || c==26 || (h->skip==ST && c=='\\')) h->skip=TEXT;
            else h->skip=c==27?ST:STRING;
            continue;
        }
        if (!h->utf && c==0x9b) { begin_csi(h); continue; }
        if (!h->utf && (c==0x90 || (c>=0x9d && c<=0x9f))) { h->skip=STRING; continue; }
        if (c==27) { h->skip=ESC; h->utf=0; continue; }
        if (h->skip==ESC) {
            if (c=='[') begin_csi(h);
            else if (c && strchr("]P^_X",c)) h->skip=STRING;
            else h->skip=(c>=32 && c<=47)?INTERMEDIATE:TEXT;
            continue;
        }
        if (h->skip==CSI) { csi_byte(h,c); continue; }
        if (h->skip==INTERMEDIATE) {
            if (c>=48 && c<=126) h->skip=TEXT;
            continue;
        }
        if (c=='\n') { h->utf=0; save_line(h); continue; }
        if (c=='\b') {
            backspace(h);
            h->utf=0; continue;
        }
        if (c=='\t') c=' ';
        if (c<32 || c==127) continue;
        if (h->len==LINE) h->overflow=true;
        // Copy only literal ASCII, after the parser has accounted for
        // controls, tabs, pending UTF-8 and the first safe splice point.
        if (!h->overflow && !h->utf && data[i]>=32 && data[i]<127) {
            size_t limit=n-i<LINE-h->len?n-i:LINE-h->len;
            size_t len=ascii_run(data+i,limit);
            memcpy(h->line+h->len,data+i,len);
            h->len+=(unsigned)len;
            i+=len-1;
            continue;
        }
        // The fallback line is bounded, but the stream parser must keep
        // tracking UTF-8 across reads even when the line is discarded.
        // Otherwise the last byte of 话 (E8 AF 9D) starts a spurious OSC
        // and a joining viewer can wait indefinitely for its terminator.
        if (c>=128 && c<192) {
            if (!h->utf) continue;
            if (!h->overflow && h->len && (unsigned char)h->line[h->len-1]==194 && c<160) {
                h->len--; h->utf=0; continue;
            }
            h->utf--;
        } else {
            if (c>=245 || c==192 || c==193) continue;
            h->utf=c>=240?3:c>=224?2:c>=194?1:0;
        }
        if (!h->overflow) h->line[h->len++]=(char)c;
    }
    return boundary;
}

static void write_history(int p,struct history *h) {
    struct peer *c=&peers[p];
    memcpy(output[p]+c->queued,h->carry,h->carry_len);
    c->queued+=h->carry_len;
    unsigned first=h->used<KEEP-h->off?h->used:KEEP-h->off;
    memcpy(output[p]+c->queued,h->ring+h->off,first);
    if (first<h->used) memcpy(output[p]+c->queued+first,h->ring,h->used-first);
    c->queued+=h->used;
    if (!h->utf && replayable(h)) {
        memcpy(output[p]+c->queued,h->line,h->len);
        c->queued+=h->len;
    }
}

static bool screen_size(const struct winsize *ws) {
    return ws->ws_col && ws->ws_col<=512 && ws->ws_row && ws->ws_row<=256;
}

// The passive VT discards OSC strings. Keep only bounded, structured
// application state for clients that attach after the initial report.
static void remember_program(GhosttyTerminal t,void *userdata,const GhosttyTerminalProgramStatus *r) {
    (void)t;
    if (r->id.len) return;
    struct session *s=userdata;
    s->program[0]=0;
    static const char *states[]={"idle","working","done","blocked","error"};
    static const char *kinds[]={"",":kind=permission",":kind=question",":kind=auth"};
    if ((unsigned)r->state>=sizeof(states)/sizeof(*states) ||
        (unsigned)r->kind>=sizeof(kinds)/sizeof(*kinds) ||
        !r->app.len || r->app.len>64) return;
    for (size_t i=0;i<r->app.len;i++) {
        unsigned char c=r->app.ptr[i];
        if (!((c>='a' && c<='z') || (c>='A' && c<='Z') ||
              (c>='0' && c<='9') || c=='-' || c=='_' || c=='.' || c=='+')) return;
    }
    snprintf(s->program,sizeof(s->program),"\033]7501;state=%s:app=%.*s%s\033\\",
             states[r->state],(int)r->app.len,(const char *)r->app.ptr,kinds[r->kind]);
}

static void forget_program(GhosttyTerminal t,void *userdata,const GhosttyTerminalSemanticPrompt *event) {
    (void)t;
    if (event->kind==GHOSTTY_SEMANTIC_PROMPT_PROMPT_START ||
        event->kind==GHOSTTY_SEMANTIC_PROMPT_COMMAND_END)
        ((struct session *)userdata)->program[0]=0;
}

static void init_screen(struct session *s,const struct winsize *ws) {
    if (!screen_size(ws)) return;
    GhosttyTerminal vt=NULL;
    if (ghostty_terminal_new(NULL,&vt,ws->ws_col,ws->ws_row)!=GHOSTTY_SUCCESS) return;
    // This passive mirror has no PTY callback, images, or filesystem access.
    uint64_t images=0;
    size_t history=512*1024, lines=384;
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT,&images);
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES,&history);
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES,&lines);
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_USERDATA,s);
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_PROGRAM_STATUS,(const void *)remember_program);
    ghostty_terminal_set(vt,GHOSTTY_TERMINAL_OPT_SEMANTIC_PROMPT,(const void *)forget_program);
    s->vt=vt;
}

/* Restore only input modes that are still enabled on the live terminal.
 * Never record and replay arbitrary CSI, clipboard commands or device queries.
 * SGR pixel coordinates must be selected after ordinary SGR if both are set. */
static bool restore_input_modes(GhosttyTerminal vt,int p) {
    static const uint16_t modes[]={1,9,1000,1002,1003,1004,1005,1006,1015,1016,2004,2048,5522};
    struct peer *c=&peers[p];
    for (size_t i=0;i<sizeof(modes)/sizeof(modes[0]);i++) {
        // Enabling in-band size reports can immediately produce a reply.
        // Only viewport-aware clients know to suppress it while previewing.
        if (modes[i]==2048 && !c->viewport) continue;
        GhosttyTerminalModeConfig mode={.mode=ghostty_mode_new(modes[i],false)};
        if (ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_MODE,&mode)!=GHOSTTY_SUCCESS ||
                !mode.value) continue;
        int n=snprintf((char*)output[p]+c->queued,OUTPUT-c->queued,
                       "\033[?%uh",(unsigned)modes[i]);
        if (n<=0 || (size_t)n>=OUTPUT-c->queued) return false;
        c->queued+=(unsigned)n;
    }
    return true;
}

static void free_screen(struct session *s) {
    if (s->render) ghostty_render_state_free(s->render);
    if (s->formatter) ghostty_formatter_free(s->formatter);
    if (s->vt) ghostty_terminal_free(s->vt);
    s->render=NULL;
    s->formatter=NULL;
    s->vt=NULL;
}

// Allocate on the first replay only. The formatter references this VT,
// while the render state is refreshed on every replay, including resize.
static bool prepare_snapshot(struct session *s) {
    if (s->formatter) return true;
    GhosttyFormatter fmt=NULL;
    GhosttyFormatterFormat format=GHOSTTY_FORMATTER_FORMAT_VT;
    GhosttyFormatterExtras extras=GHOSTTY_FORMATTER_EXTRA_STYLE;
    bool trim=false;
    if (ghostty_formatter_terminal_new(NULL,&fmt,s->vt)!=GHOSTTY_SUCCESS) return false;
    if (ghostty_formatter_set(fmt,GHOSTTY_FORMATTER_OPT_EMIT,&format)!=GHOSTTY_SUCCESS ||
        ghostty_formatter_set(fmt,GHOSTTY_FORMATTER_OPT_TRIM,&trim)!=GHOSTTY_SUCCESS ||
        ghostty_formatter_set(fmt,GHOSTTY_FORMATTER_OPT_EXTRAS,&extras)!=GHOSTTY_SUCCESS ||
        ghostty_render_state_new(NULL,&s->render)!=GHOSTTY_SUCCESS) {
        ghostty_formatter_free(fmt);
        return false;
    }
    s->formatter=fmt;
    return true;
}

static bool snapshot(struct session *s,int p) {
    struct peer *c=&peers[p];
    GhosttyTerminal vt=s->vt;
    if (!vt || !prepare_snapshot(s)) return false;
    GhosttyRenderStateCursor cursor=GHOSTTY_INIT_SIZED(GhosttyRenderStateCursor);
    GhosttyTerminalScreen screen;
    bool visible;
    uint16_t x,y;
    size_t count=0;
    // Shared scratch space: the daemon processes one replay at a time.
    static uint8_t buf[2*1024*1024];
    static struct history filtered;
    if (ghostty_formatter_format_buf(s->formatter,buf,sizeof(buf),&count)!=GHOSTTY_SUCCESS ||
        ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_CURSOR_X,&x)!=GHOSTTY_SUCCESS ||
        ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_CURSOR_Y,&y)!=GHOSTTY_SUCCESS ||
        ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_CURSOR_VISIBLE,&visible)!=GHOSTTY_SUCCESS ||
        ghostty_terminal_get(vt,GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN,&screen)!=GHOSTTY_SUCCESS ||
        ghostty_render_state_update(s->render,vt)!=GHOSTTY_SUCCESS ||
        ghostty_render_state_get(s->render,GHOSTTY_RENDER_STATE_DATA_CURSOR,&cursor)!=GHOSTTY_SUCCESS) return false;
    // Keep the same allowlist as the text fallback. Generate all non-SGR
    // controls ourselves from state, never from an untrusted escape sequence.
    memset(&filtered,0,sizeof(filtered));
    filtered.formatted=true;
    remember(&filtered,buf,count);
    if (screen==GHOSTTY_TERMINAL_SCREEN_ALTERNATE) {
        memcpy(output[p]+c->queued,"\033[?1049h",8);
        c->queued+=8;
    }
    write_history(p,&filtered);
    if (!restore_input_modes(vt,p)) return false;
    size_t program_len=strlen(s->program);
    if (program_len>=OUTPUT-c->queued) return false;
    memcpy(output[p]+c->queued,s->program,program_len);
    c->queued+=(unsigned)program_len;
    unsigned shape=cursor.visual_style==GHOSTTY_CURSOR_STYLE_BAR?5:
                   cursor.visual_style==GHOSTTY_CURSOR_STYLE_UNDERLINE?3:1;
    int n=snprintf((char*)output[p]+c->queued,OUTPUT-c->queued,
                   "\033[%u;%uH\033[%u q\033[?25%c",y+1u,x+1u,shape+!cursor.blinking,visible?'h':'l');
    if (n<=0 || (size_t)n>=OUTPUT-c->queued) return false;
    c->queued+=(unsigned)n;
    return true;
}

static void queue_bytes(int p,const unsigned char *data,unsigned len) {
    struct peer *c=&peers[p];
    if (c->behind) return;
    if (len>OUTPUT-c->queued) {
        // Replace only the slow viewer's backlog with a sanitized screen
        // when its socket next becomes writable, including fresh dimensions.
        c->behind=true;
        c->queued=0;
        return;
    }
    unsigned start=(c->head+c->queued)%OUTPUT;
    unsigned first=len>OUTPUT-start?OUTPUT-start:len;
    memcpy(output[p]+start,data,first);
    if (len>first) memcpy(output[p],data+first,len-first);
    c->queued+=len;
}

static void viewport(const struct session *s,int p) {
    if (!peers[p].viewport) return;
    char message[VIEW_NOTICE];
    int n=snprintf(message,sizeof(message),"\033]777;PawSSH;size;%u;%u;%d\007",
                   (unsigned)s->size.ws_col,(unsigned)s->size.ws_row,(peers[p].group_resize?4:0)+(s->owner==p));
    if (n>0 && (size_t)n<sizeof(message)) queue_bytes(p,(const unsigned char*)message,(unsigned)n);
}

static void update_views(const struct session *s) {
    for (int p=0;p<PEERS;p++) if (peers[p].slot==s-sessions && peers[p].viewport) {
        // Never splice our OSC inside a live Kitty APC, CSI or string. Fold
        // repeated resizes into the latest size until the stream is aligned.
        if (incomplete(&s->history)) peers[p].pending_view=true;
        else viewport(s,p);
    }
}

static void replay(struct session *s,int p,bool reset) {
    struct peer *c=&peers[p];
    // Cancel an incomplete stream before repainting an overrun display.
    const char clear[]="\030\033c";
    c->head=0;
    c->behind=false;
    c->queued=0;
    c->skip_tail=incomplete(&s->history);
    c->pending_view=false;
    viewport(s,p);
    if (reset) queue_bytes(p,(const unsigned char*)clear,sizeof(clear)-1);
    unsigned prefix=c->queued;
    if (snapshot(s,p)) return;
    c->queued=prefix;
    write_history(p,&s->history);
}
