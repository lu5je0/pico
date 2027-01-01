// One owner per tab. All pointers returned to Rust are borrowed until the
// next mutation. No libghostty callbacks outlive a call into the terminal.
#include "../../shared/clipboard.h"
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
// Physical pixels: one 5120 x 2880 RGBA frame uses 56.25 MiB.
#define PICO_IMAGE_BUDGET (64*1024*1024)
#include "../../shared/kitty_image.h"

size_t paw_vt_image_budget(void) {
    return MAX_IMAGE_BYTES;
}

#include "../../shared/terminal_cells.h"
#include "../../shared/terminal_metadata.h"
enum { MAX_REPLY=1024*1024 };

#include "../../shared/multiple_cursors.h"

typedef struct {
    uint16_t cols, rows, x, y, ime_x, ime_y;
    uint8_t shape;
    bool pending_wrap;
    uint16_t scroll_lines;
    // dimensions() caps the grid at 1024 rows.
    uint64_t dirty[16], from_below[16], ink_only[16], image_generation;
    const PicoExtra *extras;
    size_t extra_count;
    const uint16_t (*spans)[2];
} FrameInfo;

typedef struct {
    GhosttyAllocator allocator;
    size_t allocated;
    GhosttyTerminal terminal;
    const PicoClipboard *clipboard;
    void *programs;
    bool clipboard_reply;
    PicoMulti multi;
    PicoCells decoded;
    PicoScroll scroll;
    GhosttyRenderState render;
    GhosttyRenderStateRowIterator row;
    GhosttyRenderStateRowCells cells;
    GhosttyRenderStateImageIterator images;
    unsigned images_left;
    uint64_t sync_epoch;
    GhosttySizeReportSize size;
    RenderCell *cache;
    uint16_t spans[1024][2];
    size_t count;
    bool redraw;
    uint8_t *reply;
    size_t reply_len, reply_cap;
} PawVt;

// Like the clipboard, the status store is lent for one synchronous feed.
extern void pico_program_report(void *, const GhosttyTerminalProgramStatus *);

static void program_status(GhosttyTerminal t, void *userdata, const GhosttyTerminalProgramStatus *report) {
    (void)t;
    PawVt *v = userdata;
    if (v->programs) pico_program_report(v->programs, report);
}

static void shell_prompt(GhosttyTerminal t, void *userdata, const GhosttyTerminalSemanticPrompt *event) {
    if (event->kind == GHOSTTY_SEMANTIC_PROMPT_PROMPT_START ||
        event->kind == GHOSTTY_SEMANTIC_PROMPT_COMMAND_END)
        program_status(t, userdata, NULL);
}

static const PicoClipboard *pico_clipboard(void *userdata) {
    PawVt *v = userdata;
    v->clipboard_reply = v->clipboard != NULL;
    return v->clipboard;
}

// libghostty checks the image store limit after collecting/decompressing
// chunks. Bound those transient allocations too. The context and vtable
// outlive every allocation, and each tab is always accessed serially.
static void *vt_remap(void *ctx, void *old, size_t old_len, uint8_t alignment,
                      size_t len, uintptr_t address) {
    (void)address;
    PawVt *v = ctx;
    // Replacing an image can hold the old pixels, the input and the new
    // pixels at once. Leave room for the grid and scrollback as well.
    const size_t limit = 3 * MAX_IMAGE_BYTES + 16 * 1024 * 1024;
    size_t other = v->allocated - old_len;
    if (len > MAX_IMAGE_BYTES || other > limit - len || alignment > 24)
        return NULL;
    if (old && old_len == len) return old;
    size_t align = (size_t)1 << alignment;
    // realloc preserves fundamental alignment only. libghostty owns the
    // original block until the remap succeeds.
    void *ptr;
    if (align <= _Alignof(max_align_t)) {
        ptr = realloc(old, len);
    } else {
        if (old) return NULL;
        ptr = aligned_alloc(align, (len + align - 1) & ~(align - 1));
    }
    if (ptr) v->allocated = other + len;
    return ptr;
}

static void *vt_alloc(void *ctx, size_t len, uint8_t alignment, uintptr_t address) {
    return vt_remap(ctx, NULL, 0, alignment, len, address);
}

static void vt_free(void *ctx, void *ptr, size_t len, uint8_t alignment, uintptr_t address) {
    (void)address;
    (void)alignment;
    PawVt *v = ctx;
    v->allocated -= len;
    free(ptr);
}

static void free_cache(PawVt *v) {
    for (size_t i = 0; i < v->count; i++) {
        if (v->cache[i].extra) free(v->cache[i].extra);
    }
    free(v->cache);
}

void paw_vt_free(PawVt *v) {
    if (!v) return;
    if (v->images) ghostty_render_state_image_iterator_free(v->images);
    if (v->cells) ghostty_render_state_row_cells_free(v->cells);
    if (v->row) ghostty_render_state_row_iterator_free(v->row);
    if (v->render) ghostty_render_state_free(v->render);
    if (v->terminal) ghostty_terminal_free(v->terminal);
    pico_scroll_clear(&v->scroll);
    free_cache(v);
    mc_clear(&v->multi);
    free(v->reply);
    free(v);
}

static void write_pty(GhosttyTerminal t, void *userdata, const uint8_t *bytes, size_t len) {
    (void)t;
    PawVt *v = userdata;
    // OSC 5522 can emit a full clipboard image as a sequence of base64 chunks.
    size_t limit = v->clipboard_reply ? 96u * 1024 * 1024 : MAX_REPLY;
    if (!bytes || !len || v->reply_len >= limit || len > limit - v->reply_len) return;
    size_t total = v->reply_len + len;
    if (total > v->reply_cap) {
        size_t cap = v->reply_cap ? v->reply_cap : 256;
        while (cap < total) cap *= 2;
        if (cap > limit) cap = limit;
        uint8_t *p = realloc(v->reply, cap);
        if (!p) return;
        v->reply = p;
        v->reply_cap = cap;
    }
    memcpy(v->reply + v->reply_len, bytes, len);
    v->reply_len = total;
}

// Batches can end one synchronized frame and start the next. Count
// completed holds even when mode 2026 looks unchanged across a write.
static void render_hold(GhosttyTerminal t, void *userdata, bool held) {
    (void)t;
    if (!held) ((PawVt *)userdata)->sync_epoch++;
}

uint64_t paw_vt_sync_epoch(const PawVt *v) {
    return v->sync_epoch;
}

bool paw_vt_receiving_image(const PawVt *v) {
    return pico_kitty_receiving(v->terminal);
}

static bool report_size(GhosttyTerminal t, void *userdata, GhosttySizeReportSize *size) {
    (void)t;
    *size = ((PawVt *)userdata)->size;
    return true;
}

static bool report_dark(GhosttyTerminal t, void *userdata, GhosttyColorScheme *scheme) {
    (void)t;
    (void)userdata;
    *scheme = GHOSTTY_COLOR_SCHEME_DARK;
    return true;
}

static GhosttyColorRgb rgb(uint32_t c) {
    return (GhosttyColorRgb){ (uint8_t)(c >> 16), (uint8_t)(c >> 8), (uint8_t)c };
}

extern bool paw_decode_png(const uint8_t *data, size_t len, uint8_t *rgba,
                           uint32_t width, uint32_t height);

static uint32_t png_dimension(const uint8_t *p) {
    return ((uint32_t)p[0]<<24) | ((uint32_t)p[1]<<16) | ((uint32_t)p[2]<<8) | p[3];
}

static bool decode_png(void *userdata, const GhosttyAllocator *alloc,
                       const uint8_t *bytes, size_t len, GhosttySysImage *out) {
    (void)userdata;
    if (!bytes || len < 33 || len > MAX_IMAGE_BYTES ||
        memcmp(bytes, "\x89PNG\r\n\x1a\n\0\0\0\rIHDR", 16)) return false;
    uint32_t w = png_dimension(bytes + 16), h = png_dimension(bytes + 20);
    if (!valid_image(w,h)) return false;
    size_t size = (size_t)w*h*4;
    uint8_t *rgba = ghostty_alloc(alloc, size);
    if (!rgba) return false;
    // The Rust decoder receives a fully initialized, exclusive slice.
    memset(rgba, 0, size);
    if (!paw_decode_png(bytes, len, rgba, w, h)) {
        ghostty_free(alloc, rgba, size);
        return false;
    }
    *out = (GhosttySysImage){.width=w, .height=h, .data=rgba, .data_len=size};
    return true;
}

bool paw_vt_setup(void) {
    return ghostty_sys_set(GHOSTTY_SYS_OPT_DECODE_PNG, (const void *)decode_png) == GHOSTTY_SUCCESS;
}

static bool configure(PawVt *v) {
    // Same Kitty Gruvbox palette as the Android terminal in native/relay.c.
    static const uint32_t theme[16] = {
        0x353535, 0xd73925, 0xa8a521, 0xdfa82a, 0x549699, 0xbf7897, 0x79aa7d, 0xb7a996,
        0xa39586, 0xfe6142, 0xc4c431, 0xfcc73c, 0x94b3a8, 0xdc9aab, 0x9dd08e, 0xefe1bf
    };
    GhosttyColorRgb palette[256], fg = rgb(0xecdbb2), bg = rgb(0x252525);
    ghostty_color_palette_default(palette);
    for (size_t i = 0; i < 16; i++) palette[i] = rgb(theme[i]);
    const size_t history = 4 * 1024 * 1024;
    const uint64_t image_budget = MAX_IMAGE_BYTES;
    const size_t apc_budget = 32 * 1024 * 1024;
    GhosttyTerminal t = v->terminal;
    // File paths and POSIX shared memory always refer to the desktop host.
    const char *tmp = getenv("TMPDIR");
    if (!tmp || !*tmp) tmp = "/tmp";
    const GhosttyString temp_dir = { .ptr = (const uint8_t *)tmp, .len = strlen(tmp) };
    const bool enabled = true;
    return ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_FILE, &enabled) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_TEMP_FILE, &temp_dir) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_SHARED_MEM, &enabled) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_APC_MAX_BYTES_KITTY, &apc_budget) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &image_budget) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_USERDATA, v) == GHOSTTY_SUCCESS &&
           pico_install_clipboard(t) &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_PROGRAM_STATUS, (const void *)program_status) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_SEMANTIC_PROMPT, (const void *)shell_prompt) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_RENDER_HOLD, (const void *)render_hold) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void *)write_pty) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_SIZE, (const void *)report_size) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_SCHEME, (const void *)report_dark) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &history) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_PALETTE, palette) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND, &fg) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND, &bg) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_CURSOR, &fg) == GHOSTTY_SUCCESS;
}

PawVt *paw_vt_new(uint16_t cols, uint16_t rows) {
    static const GhosttyAllocatorVtable allocator = {
        .alloc=vt_alloc, .remap=vt_remap, .free=vt_free
    };
    PawVt *v = calloc(1, sizeof(*v));
    if (!v) return NULL;
    v->allocator = (GhosttyAllocator){.ctx=v, .vtable=&allocator};
    v->size = (GhosttySizeReportSize){.columns=cols, .rows=rows, .cell_width=8, .cell_height=16};
    v->redraw = true;
    if (ghostty_terminal_new(&v->allocator, &v->terminal, cols, rows) != GHOSTTY_SUCCESS ||
        !configure(v) ||
        ghostty_terminal_resize(v->terminal, cols, rows, 8, 16) != GHOSTTY_SUCCESS ||
        ghostty_render_state_new(NULL, &v->render) != GHOSTTY_SUCCESS ||
        ghostty_render_state_row_iterator_new(NULL, &v->row) != GHOSTTY_SUCCESS ||
        ghostty_render_state_row_cells_new(NULL, &v->cells) != GHOSTTY_SUCCESS) {
        paw_vt_free(v);
        return NULL;
    }
    return v;
}

const uint8_t *paw_vt_write(PawVt *v, const uint8_t *bytes, size_t n, size_t *len,
                            const PicoClipboard *clipboard, void *programs) {
    // A previous reply is borrowed only until the next call.
    if (!v->reply_len && v->reply_cap > MAX_REPLY) {
        free(v->reply);
        v->reply = NULL;
        v->reply_cap = 0;
    }
    v->programs = programs;
    v->clipboard = clipboard;
    if (n) mc_write(&v->multi, v->terminal, v->size, write_pty, v, bytes, n);
    v->programs = NULL;
    v->clipboard = NULL;
    v->clipboard_reply = false;
    *len = v->reply_len;
    v->reply_len = 0;
    return v->reply;
}

// Mode 5522 events list types without consuming clipboard data.
static bool no_paste_text(void *ud, GhosttyString mime, GhosttyWriter writer) {
    (void)ud; (void)mime; (void)writer;
    return false;
}

bool paw_vt_paste_event(PawVt *v, const uint8_t *name, size_t len, bool primary) {
    GhosttyString mime = {name, len};
    GhosttyPaste paste = {
        .size = sizeof(paste),
        .source = GHOSTTY_PASTE_SOURCE_CLIPBOARD,
        .location = primary ? GHOSTTY_CLIPBOARD_LOCATION_PRIMARY : GHOSTTY_CLIPBOARD_LOCATION_STANDARD,
        .mimes = &mime, .mimes_len = 1,
        .reader = {.read = no_paste_text},
    };
    return ghostty_terminal_paste(v->terminal, &paste, NULL) == GHOSTTY_SUCCESS;
}

size_t paw_vt_pwd(const PawVt *v, char *buf, size_t capacity) {
    return capacity >= PICO_CWD_CAP ? pico_cwd(v->terminal, buf) : 0;
}

void paw_vt_clear_pwd(PawVt *v) {
    ghostty_terminal_set(v->terminal, GHOSTTY_TERMINAL_OPT_PWD, NULL);
}

const uint8_t *paw_vt_title(const PawVt *v, size_t *len) {
    GhosttyString title = {0};
    if (ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_TITLE, &title) != GHOSTTY_SUCCESS)
        return NULL;
    *len = title.len;
    return title.ptr;
}

bool paw_vt_kitty_keyboard(const PawVt *v) {
    GhosttyKittyKeyFlags flags = 0;
    return ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_KITTY_KEYBOARD_FLAGS,
                                &flags) == GHOSTTY_SUCCESS &&
           (flags & (GHOSTTY_KITTY_KEY_DISAMBIGUATE | GHOSTTY_KITTY_KEY_REPORT_ALL));
}

bool paw_vt_mode(const PawVt *v, uint16_t number) {
    if (number > 32767) return false;
    GhosttyTerminalModeConfig mode = {.mode = ghostty_mode_new(number, false)};
    return ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_MODE, &mode) == GHOSTTY_SUCCESS && mode.value;
}

bool paw_vt_resize(PawVt *v, uint16_t cols, uint16_t rows, uint16_t width, uint16_t height) {
    GhosttySizeReportSize old = v->size;
    if (cols == old.columns && rows == old.rows && width == old.cell_width && height == old.cell_height)
        return true;
    // libghostty may synchronously issue a mode 2048 size report. Make the
    // new size visible to the callback, but commit both changes together.
    size_t pending = v->reply_len;
    v->size = (GhosttySizeReportSize){.columns=cols, .rows=rows, .cell_width=width, .cell_height=height};
    if (ghostty_terminal_resize(v->terminal, cols, rows, width, height) != GHOSTTY_SUCCESS) {
        v->size = old;
        v->reply_len = pending;
        return false;
    }
    mc_resize(&v->multi, old, v->size);
    v->redraw = true;
    return true;
}

// Read-only copy mode samples pages on the UI thread and restores the original
// viewport before the next PTY update. Offsets count rows from history start.
bool paw_vt_scrollbar(PawVt *v, uint64_t *total, uint64_t *offset) {
    GhosttyTerminalScrollbar bar = {0};
    if (ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_SCROLLBAR, &bar) != GHOSTTY_SUCCESS) return false;
    *total = bar.total;
    *offset = bar.offset;
    return true;
}

void paw_vt_seek(PawVt *v, size_t row) {
    GhosttyTerminalScrollViewport op = {
        .tag = GHOSTTY_TERMINAL_SCROLL_VIEWPORT_ROW, .value = {.row = row}
    };
    ghostty_terminal_scroll_viewport(v->terminal, op);
}

bool paw_vt_scroll(PawVt *v, int32_t lines, bool bottom) {
    bool pinned = false;
    if (bottom && ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_VIEWPORT_ACTIVE,
                                       &pinned) == GHOSTTY_SUCCESS && pinned) return false;
    GhosttyTerminalScrollViewport op = {
        .tag = bottom ? GHOSTTY_TERMINAL_SCROLL_VIEWPORT_BOTTOM : GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA,
        .value = {.delta = -(intptr_t)lines}
    };
    ghostty_terminal_scroll_viewport(v->terminal, op);
    return true;
}

static bool copy_text(GhosttyRenderStateRowCells cells, RenderCell *out) {
    GhosttyBuffer buf = {.ptr = out->text, .cap = sizeof(out->text)};
    GhosttyResult rc = ghostty_render_state_row_cells_get(
        cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_UTF8, &buf);
    if (rc == GHOSTTY_OUT_OF_SPACE) {
        if (buf.len <= sizeof(out->text) || buf.len > UINT16_MAX) return false;
        uint8_t *p = realloc(out->extra, buf.len);
        if (!p) return false;
        out->extra = p;
        buf.ptr = p;
        buf.cap = buf.len;
        rc = ghostty_render_state_row_cells_get(
            cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_UTF8, &buf);
    }
    if (rc != GHOSTTY_SUCCESS || buf.len > buf.cap) return false;
    out->len = (uint16_t)buf.len;
    return true;
}

typedef enum { ROW_ERROR, ROW_INLINE, ROW_OVERFLOW, ROW_MOVED, ROW_UNCHANGED } RowResult;

static RowResult render_row(PawVt *v, RenderCell *out, const GhosttyRenderStateColors *colors,
                            uint16_t y, uint16_t offset, void *previous) {
    GhosttyRow row;
    bool wrapped;
    if (ghostty_render_state_row_get(v->row, GHOSTTY_RENDER_STATE_ROW_DATA_RAW, &row) != GHOSTTY_SUCCESS ||
        ghostty_row_get(row, GHOSTTY_ROW_DATA_WRAP, &wrapped) != GHOSTTY_SUCCESS) return ROW_ERROR;
    PicoRow line;
    if (!pico_row_begin(&line, &v->decoded, v->row, v->cells, colors, v->size.columns) ||
        !pico_scroll_row(&v->scroll, &line, y, offset, wrapped, previous != NULL)) return ROW_ERROR;
    if (line.unchanged) return ROW_UNCHANGED;
    if (line.moved) return ROW_MOVED;
    if (previous) memcpy(previous, out, v->size.columns * sizeof(*out));
    RowResult result = ROW_INLINE;
    for (uint16_t x = 0; x < v->size.columns; x++, out++) {
        const PicoCell *cell = pico_row_cell(&line, x);
        if (!cell) return ROW_ERROR;
        out->flags = line.paint.flags | cell->flags |
                     (wrapped && x + 1 == v->size.columns ? WRAP : 0);
        out->bg = line.paint.bg;
        out->fg = line.paint.fg;
        // Keep unused bytes zero for exact row comparisons.
        bool visible = !line.paint.hidden && !(cell->flags & SPACER);
        if (visible && pico_cluster(cell)) {
            memset(out->text, 0, sizeof(out->text));
            if (!copy_text(line.cells, out)) return ROW_ERROR;
            // realloc can keep the same address while changing the text.
            if (out->len > sizeof(out->text)) result = ROW_OVERFLOW;
        } else {
            uint32_t cp = visible ? cell->codepoint : 0;
            out->len = 0;
            memcpy(out->text, &cp, sizeof(cp));
            out->text[4] = 0;
        }
        if (out->extra && out->len <= sizeof(out->text)) {
            free(out->extra);
            out->extra = NULL;
        }
    }
    return result;
}

static PicoSample mc_sample(const void *cells, size_t i) {
    const RenderCell *cell = (const RenderCell *)cells + i;
    return (PicoSample){cell->flags, cell->fg, cell->bg};
}

const RenderCell *paw_vt_frame(PawVt *v, FrameInfo *info) {
    uint16_t cols = v->size.columns, rows = v->size.rows;
    *info = (FrameInfo){.cols=cols, .rows=rows, .scroll_lines=1, .spans=v->spans};
    if (rows > sizeof(info->dirty) * 8 || cols > 1024) return NULL;
    size_t count = (size_t)cols * rows;
    if (count != v->count) {
        RenderCell *next = calloc(count, sizeof(*next));
        if (!next) return NULL;
        free_cache(v);
        v->cache = next;
        v->count = count;
        v->redraw = true;
    }
    // A failed update must force a full refresh next time. Rust has not
    // consumed any of the rows partially updated by an unsuccessful call.
    bool redraw = v->redraw;
    v->redraw = true;
    if (ghostty_render_state_update(v->render, v->terminal) != GHOSTTY_SUCCESS) return NULL;
    GhosttyRenderStateCursor cursor = GHOSTTY_INIT_SIZED(GhosttyRenderStateCursor);
    GhosttyRenderStateColors colors = GHOSTTY_INIT_SIZED(GhosttyRenderStateColors);
    uint16_t width, height;
    if (ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_COLS, &width) != GHOSTTY_SUCCESS ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_ROWS, &height) != GHOSTTY_SUCCESS ||
        width != cols || height != rows ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_CURSOR, &cursor) != GHOSTTY_SUCCESS ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_COLORS, &colors) != GHOSTTY_SUCCESS ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_IMAGE_PLACEMENTS_GENERATION,
                                 &info->image_generation) != GHOSTTY_SUCCESS ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR, &v->row) != GHOSTTY_SUCCESS)
        return NULL;
    ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_CURSOR_PENDING_WRAP, &info->pending_wrap);
    PicoCursor draw = pico_cursor(&cursor, cols, rows);
    info->x = (uint16_t)draw.x;
    info->y = (uint16_t)draw.y;
    info->ime_x = draw.ime_x;
    info->ime_y = draw.ime_y;
    info->shape = draw.shape;
    if (redraw) {
        GhosttyRenderStateDirty all = GHOSTTY_RENDER_STATE_DIRTY_FULL;
        if (ghostty_render_state_set(v->render, GHOSTTY_RENDER_STATE_OPT_DIRTY, &all) != GHOSTTY_SUCCESS)
            return NULL;
    }
    if (!pico_scroll_begin(&v->scroll, v->render, cols, rows, redraw)) return NULL;
    uint16_t y, rendered = 0;
    // One scratch row, regardless of viewport height. After two broad
    // rewrites the remaining rows are cheaper to update in one pass.
    uint8_t previous[cols * sizeof(RenderCell)];
    unsigned broad = 0;
    bool compare = !redraw && cols >= 24;
    while (ghostty_render_state_row_iterator_next_dirty(v->row, &y)) {
        if (y >= rows) return NULL;
        RenderCell *row = v->cache + (size_t)y * cols;
        if (!pico_scroll_offset(&v->scroll, v->row, y, rows, &info->scroll_lines)) return NULL;
        size_t below = y + info->scroll_lines;
        size_t delta = (size_t)info->scroll_lines * cols;
        // A nonempty span proves this row changed. Without a span check,
        // rule out identical rows before overwriting the destination.
        bool can_move = !redraw && below < rows &&
            !(info->dirty[below / 64] & (UINT64_C(1) << (below % 64))) &&
            (compare || memcmp(row, row + delta, cols * sizeof(*row)) != 0);
        RowResult result = render_row(v, row, &colors, y, can_move ? info->scroll_lines : 0,
                                      compare ? previous : NULL);
        if (result == ROW_ERROR) return NULL;
        if (result == ROW_UNCHANGED) continue;
        // Compare resolved cells, not page-local style IDs.
        uint16_t *span = v->spans[y];
        span[0] = 0;
        span[1] = cols;
        if (compare && result != ROW_OVERFLOW) {
            if (result == ROW_MOVED)
                pico_row_span(row, row + delta, sizeof(*row), cols, span);
            else
                pico_row_span(previous, row, sizeof(*row), cols, span);
            if (span[1] - span[0] > cols * 3 / 4 && ++broad == 2) compare = false;
        }
        if (result == ROW_MOVED) memcpy(row, row + delta, cols * sizeof(*row));
        if (can_move && span[0] != span[1] && result != ROW_OVERFLOW) {
            uint64_t bit = UINT64_C(1) << (y % 64);
            if (result == ROW_MOVED || memcmp(row, row + delta, cols * sizeof(*row)) == 0) {
                info->from_below[y / 64] |= bit;
            } else if (v->scroll.full_update && pico_same_ink(row, row + delta, cols)) {
                info->ink_only[y / 64] |= bit;
            }
        }
        info->dirty[y / 64] |= UINT64_C(1) << (y % 64);
        rendered++;
    }
    if ((redraw && rendered != rows) || ghostty_render_state_clean(v->render) != GHOSTTY_SUCCESS)
        return NULL;
    if (!mc_prepare(&v->multi, v->terminal, v->size, info->x, info->y,
                    info->shape, v->cache, mc_sample)) return NULL;
    info->extras = v->multi.view;
    info->extra_count = v->multi.used;
    v->redraw = false;
    return v->cache;
}

// Image pixels are borrowed from libghostty until the next terminal mutation.
// The renderer already handles scrolling, virtual placements and source crops.
bool paw_vt_images(PawVt *v) {
    v->images_left = MAX_PLACEMENTS;
    if (!v->images && ghostty_render_state_image_iterator_new(NULL, &v->images) != GHOSTTY_SUCCESS)
        return false;
    return ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR,
                                    &v->images) == GHOSTTY_SUCCESS;
}

bool paw_vt_next_image(PawVt *v, ImageInfo *i) {
    GhosttyImageLayer layer;
    return pico_next_image(v->images, &v->images_left, v->size, i, &layer);
}

static bool copy_bgra_crop(const uint8_t *pixels, uint32_t width, size_t channels,
                           const ImageInfo *i, uint8_t *restrict dst) {
    const uint8_t *src = pixels + ((size_t)i->sy * width + i->sx) * channels;
    return pico_copy_pixels(src, (size_t)width * channels, channels, i->sw, i->sh,
                            dst, (size_t)i->sw * 4, PICO_BGRA);
}

// Called only on a texture cache miss. Validate the entire transfer before
// writing. On success dst[0..len] is fully initialized in GPUI's BGRA order.
bool paw_vt_copy_bgra(PawVt *v, const ImageInfo *i, uint8_t *restrict dst,
                      size_t len, bool *opaque) {
    GhosttyKittyGraphics graphics = NULL;
    if (ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &graphics) != GHOSTTY_SUCCESS ||
        !graphics || !valid_image(i->sw, i->sh) || len != (size_t)i->sw*i->sh*4) return false;
    PicoImagePixels pixels;
    if (!pico_read_image(graphics, i->id, &pixels) ||
        !pico_image_fits(i, pixels.width, pixels.height)) return false;
    *opaque = copy_bgra_crop(pixels.data, pixels.width, pixels.channels, i, dst);
    return true;
}

#if defined(__linux__) || defined(__APPLE__)
#endif
