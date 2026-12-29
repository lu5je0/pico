// One owner per tab. All pointers returned to Rust are borrowed until the
// next mutation. No libghostty callbacks outlive a call into the terminal.
#include "../../shared/clipboard.h"
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#if defined(__aarch64__) && defined(__ARM_NEON)
#include <arm_neon.h>
#endif

enum { BOLD=1, ITALIC=2, UNDERLINE=4, STRIKE=8, SPACER=16, WIDE=32, WRAP=64, MAX_REPLY=1024*1024 };
enum { MAX_IMAGE_BYTES=24*1024*1024, MAX_IMAGE_SIDE=8192, MAX_PLACEMENTS=2048 };

#include "../../shared/multiple_cursors.h"

// Shared layout with src/terminal/vt.rs. Most graphemes fit inline. Longer UTF-8
// sequences are owned by the cell and replaced when its row changes.
typedef struct {
    uint32_t fg, bg;
    uint16_t len;
    uint8_t flags, text[5];
    uint8_t *extra;
} RenderCell;

typedef struct {
    uint16_t cols, rows, x, y;
    uint8_t shape;
    bool pending_wrap;
    // dimensions() caps the grid at 1024 rows.
    uint64_t dirty[16], image_generation;
    const PicoExtra *extras;
    size_t extra_count;
} FrameInfo;

typedef struct {
    uint64_t generation;
    uint32_t id;
    int32_t x, y, z;
    uint32_t width, height, sx, sy, sw, sh;
} ImageInfo;

typedef struct {
    GhosttyAllocator allocator;
    size_t allocated;
    GhosttyTerminal terminal;
    const PicoClipboard *clipboard;
    PicoMulti multi;
    GhosttyRenderState render;
    GhosttyRenderStateRowIterator row;
    GhosttyRenderStateRowCells cells;
    GhosttyRenderStateImageIterator images;
    unsigned images_left;
    uint64_t sync_epoch;
    GhosttySizeReportSize size;
    RenderCell *cache;
    size_t count;
    bool redraw;
    uint8_t *reply;
    size_t reply_len, reply_cap;
} PawVt;

static const PicoClipboard *pico_clipboard(void *userdata) {
    return ((PawVt *)userdata)->clipboard;
}

// libghostty checks the image store limit after collecting/decompressing
// chunks. Bound those transient allocations too. The context and vtable
// outlive every allocation, and each tab is always accessed serially.
static void *vt_alloc(void *ctx, size_t len, uint8_t alignment, uintptr_t address) {
    (void)address;
    PawVt *v = ctx;
    if (len > 48*1024*1024 || v->allocated > 128*1024*1024 - len || alignment > 24)
        return NULL;
    size_t align = (size_t)1 << alignment;
    void *ptr = align <= _Alignof(max_align_t) ? malloc(len) :
                aligned_alloc(align, (len + align - 1) & ~(align - 1));
    if (ptr) v->allocated += len;
    return ptr;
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
    free_cache(v);
    mc_clear(&v->multi);
    free(v->reply);
    free(v);
}

static void write_pty(GhosttyTerminal t, void *userdata, const uint8_t *bytes, size_t len) {
    (void)t;
    PawVt *v = userdata;
    if (!bytes || !len || len > MAX_REPLY - v->reply_len) return;
    size_t total = v->reply_len + len;
    if (total > v->reply_cap) {
        size_t cap = v->reply_cap ? v->reply_cap : 256;
        while (cap < total) cap *= 2;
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

static uint32_t pack(GhosttyColorRgb c) {
    return ((uint32_t)c.r << 16) | ((uint32_t)c.g << 8) | c.b;
}

extern bool paw_decode_png(const uint8_t *data, size_t len, uint8_t *rgba,
                           uint32_t width, uint32_t height);

static uint32_t png_dimension(const uint8_t *p) {
    return ((uint32_t)p[0]<<24) | ((uint32_t)p[1]<<16) | ((uint32_t)p[2]<<8) | p[3];
}

static bool valid_image(uint32_t width, uint32_t height) {
    return width && height && width <= MAX_IMAGE_SIDE && height <= MAX_IMAGE_SIDE &&
           (uint64_t)width * height * 4 <= MAX_IMAGE_BYTES;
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
    const bool disabled = false;
    GhosttyTerminal t = v->terminal;
    // A remote PTY may only provide bytes inline, never a filesystem path
    // or shared memory handle. Do not enable animation ticking.
    return ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_FILE, &disabled) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_TEMP_FILE, NULL) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_SHARED_MEM, &disabled) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_APC_MAX_BYTES_KITTY, &apc_budget) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &image_budget) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_USERDATA, v) == GHOSTTY_SUCCESS &&
           pico_install_clipboard(t) &&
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
    static const GhosttyAllocatorVtable allocator = {.alloc=vt_alloc, .free=vt_free};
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
                            const PicoClipboard *clipboard) {
    v->clipboard = clipboard;
    if (n) mc_write(&v->multi, v->terminal, v->size, write_pty, v, bytes, n);
    v->clipboard = NULL;
    *len = v->reply_len;
    v->reply_len = 0;
    return v->reply;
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
    } else if (out->extra) {
        free(out->extra);
        out->extra = NULL;
    }
    if (rc != GHOSTTY_SUCCESS || buf.len > buf.cap) return false;
    out->len = (uint16_t)buf.len;
    return true;
}

static bool render_row(PawVt *v, RenderCell *out, const GhosttyRenderStateColors *colors) {
    GhosttyRow row;
    bool wrapped;
    if (ghostty_render_state_row_get(v->row, GHOSTTY_RENDER_STATE_ROW_DATA_RAW, &row) != GHOSTTY_SUCCESS ||
        ghostty_row_get(row, GHOSTTY_ROW_DATA_WRAP, &wrapped) != GHOSTTY_SUCCESS) return false;
    GhosttyRenderStateRowCells cells = v->cells;
    if (ghostty_render_state_row_get(v->row, GHOSTTY_RENDER_STATE_ROW_DATA_CELLS, &cells) != GHOSTTY_SUCCESS)
        return false;
    for (uint16_t x = 0; x < v->size.columns; x++, out++) {
        GhosttyCell raw;
        GhosttyCellWide wide;
        GhosttyStyle style;
        if (!ghostty_render_state_row_cells_next(cells) ||
            ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW, &raw) != GHOSTTY_SUCCESS ||
            ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, &wide) != GHOSTTY_SUCCESS ||
            ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE, &style) != GHOSTTY_SUCCESS)
            return false;
        GhosttyColorRgb fg, bg;
        if (ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_FG_COLOR, &fg) != GHOSTTY_SUCCESS)
            fg = colors->foreground;
        if (ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_BG_COLOR, &bg) != GHOSTTY_SUCCESS)
            bg = colors->background;
        GhosttyStyleFlags f = style.flags;
        if (f & GHOSTTY_STYLE_FLAG_INVERSE) {
            GhosttyColorRgb saved = fg;
            fg = bg;
            bg = saved;
        }
        if (f & GHOSTTY_STYLE_FLAG_FAINT)
            fg = (GhosttyColorRgb){(fg.r+bg.r)/2, (fg.g+bg.g)/2, (fg.b+bg.b)/2};
        bool spacer = wide == GHOSTTY_CELL_WIDE_SPACER_TAIL || wide == GHOSTTY_CELL_WIDE_SPACER_HEAD;
        out->flags = ((f & GHOSTTY_STYLE_FLAG_BOLD) ? BOLD : 0) |
                     ((f & GHOSTTY_STYLE_FLAG_ITALIC) ? ITALIC : 0) |
                     (GHOSTTY_STYLE_UNDERLINE(style) ? UNDERLINE : 0) |
                     ((f & GHOSTTY_STYLE_FLAG_STRIKETHROUGH) ? STRIKE : 0) |
                     (spacer ? SPACER : 0) |
                     (wide == GHOSTTY_CELL_WIDE_WIDE ? WIDE : 0) |
                     (wrapped && x + 1 == v->size.columns ? WRAP : 0);
        out->bg = pack(bg);
        out->fg = (f & GHOSTTY_STYLE_FLAG_INVISIBLE) ? out->bg : pack(fg);
        if (spacer || (f & GHOSTTY_STYLE_FLAG_INVISIBLE)) out->len = 0;
        else if (!copy_text(cells, out)) return false;
    }
    return true;
}

static PicoSample mc_sample(const void *cells, size_t i) {
    const RenderCell *cell = (const RenderCell *)cells + i;
    return (PicoSample){cell->flags, cell->fg, cell->bg};
}

const RenderCell *paw_vt_frame(PawVt *v, FrameInfo *info) {
    uint16_t cols = v->size.columns, rows = v->size.rows;
    *info = (FrameInfo){.cols=cols, .rows=rows, .x=UINT16_MAX};
    if (rows > sizeof(info->dirty) * 8) return NULL;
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
    if (cursor.visible && cursor.viewport_has_value && cursor.viewport_x < cols && cursor.viewport_y < rows) {
        // DECSCUSR applies to the whole glyph. A CUP command or pending wrap
        // can leave the real VT cursor on the second cell. Only normalize the
        // drawing coordinate, preserving the PTY's reported cursor position.
        info->x = cursor.viewport_x - (cursor.wide_tail && cursor.viewport_x > 0);
        info->y = cursor.viewport_y;
    }
    info->shape = cursor.visual_style == GHOSTTY_CURSOR_STYLE_BAR ? 1 :
                      cursor.visual_style == GHOSTTY_CURSOR_STYLE_UNDERLINE ? 2 : 0;
    if (redraw) {
        GhosttyRenderStateDirty all = GHOSTTY_RENDER_STATE_DIRTY_FULL;
        if (ghostty_render_state_set(v->render, GHOSTTY_RENDER_STATE_OPT_DIRTY, &all) != GHOSTTY_SUCCESS)
            return NULL;
    }
    uint16_t y, rendered = 0;
    while (ghostty_render_state_row_iterator_next_dirty(v->row, &y)) {
        if (y >= rows || !render_row(v, v->cache + (size_t)y * cols, &colors))
            return NULL;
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

#define IDATA(key) GHOSTTY_RENDER_STATE_IMAGE_DATA_##key
#define GDATA(key) GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_##key
bool paw_vt_next_image(PawVt *v, ImageInfo *i) {
    static const GhosttyRenderStateImageData keys[] = {
        IDATA(PROTOCOL), IDATA(IMAGE_ID), IDATA(IMAGE_GENERATION), IDATA(Z),
        IDATA(VIEWPORT_COL), IDATA(VIEWPORT_ROW), IDATA(CELL_OFFSET_X), IDATA(CELL_OFFSET_Y),
        IDATA(PIXEL_WIDTH), IDATA(PIXEL_HEIGHT), IDATA(SOURCE_X), IDATA(SOURCE_Y),
        IDATA(SOURCE_WIDTH), IDATA(SOURCE_HEIGHT)
    };
    while (v->images_left && ghostty_render_state_image_iterator_next(v->images)) {
        v->images_left--;
        GhosttyImageProtocol protocol;
        int32_t col, row;
        uint32_t dx, dy;
        void *values[] = {&protocol, &i->id, &i->generation, &i->z, &col, &row, &dx, &dy,
                          &i->width, &i->height, &i->sx, &i->sy, &i->sw, &i->sh};
        if (ghostty_render_state_image_get_multi(v->images, sizeof(keys)/sizeof(keys[0]),
                keys, values, NULL) != GHOSTTY_SUCCESS || protocol != GHOSTTY_IMAGE_PROTOCOL_KITTY)
            continue;
        int64_t x = (int64_t)col * v->size.cell_width + dx;
        int64_t y = (int64_t)row * v->size.cell_height + dy;
        if (!i->width || !i->height || !valid_image(i->sw, i->sh) ||
            i->width > 32768 || i->height > 32768 ||
            x >= (int64_t)v->size.columns * v->size.cell_width ||
            y >= (int64_t)v->size.rows * v->size.cell_height ||
            x + i->width <= 0 || y + i->height <= 0) continue;
        i->x = (int32_t)x;
        i->y = (int32_t)y;
        return true;
    }
    return false;
}

// Convert only visible pixels. Each row has its own tail because the source
// stride may include transparent pixels on either side of the crop.
static bool copy_bgra_crop(const uint8_t *pixels, uint32_t width, size_t channels,
                           const ImageInfo *i, uint8_t *restrict dst) {
    uint8_t alpha = 255;
#if defined(__aarch64__) && defined(__ARM_NEON)
    uint8x16_t alphas = vdupq_n_u8(255);
#endif
    for (uint32_t row = 0; row < i->sh; row++) {
        const uint8_t *src = pixels + ((size_t)(i->sy + row) * width + i->sx) * channels;
        uint32_t x = 0;
#if defined(__aarch64__) && defined(__ARM_NEON)
        for (; x + 16 <= i->sw; x += 16, dst += 64, src += 16 * channels) {
            uint8x16x4_t bgra;
            if (channels == 4) {
                uint8x16x4_t rgba = vld4q_u8(src);
                bgra = (uint8x16x4_t){{rgba.val[2], rgba.val[1], rgba.val[0], rgba.val[3]}};
                alphas = vandq_u8(alphas, rgba.val[3]);
            } else {
                uint8x16x3_t rgb = vld3q_u8(src);
                bgra = (uint8x16x4_t){{rgb.val[2], rgb.val[1], rgb.val[0], vdupq_n_u8(255)}};
            }
            vst4q_u8(dst, bgra);
        }
#endif
        // Constant strides also let compilers vectorize non-NEON targets.
        if (channels == 4) {
            for (; x < i->sw; x++, dst += 4, src += 4) {
                dst[0] = src[2]; dst[1] = src[1]; dst[2] = src[0]; dst[3] = src[3];
                alpha &= src[3];
            }
        } else {
            for (; x < i->sw; x++, dst += 4, src += 3) {
                dst[0] = src[2]; dst[1] = src[1]; dst[2] = src[0]; dst[3] = 255;
            }
        }
    }
#if defined(__aarch64__) && defined(__ARM_NEON)
    alpha &= vminvq_u8(alphas);
#endif
    return alpha == 255;
}

// Called only on a texture cache miss. Validate the entire transfer before
// writing. On success dst[0..len] is fully initialized in GPUI's BGRA order.
bool paw_vt_copy_bgra(PawVt *v, const ImageInfo *i, uint8_t *restrict dst,
                      size_t len, bool *opaque) {
    GhosttyKittyGraphics graphics = NULL;
    if (ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &graphics) != GHOSTTY_SUCCESS ||
        !graphics || !valid_image(i->sw, i->sh) || len != (size_t)i->sw*i->sh*4) return false;
    GhosttyKittyGraphicsImage image = ghostty_kitty_graphics_image(graphics, i->id);
    GhosttyKittyImageFormat format;
    GhosttyString data = {0};
    uint32_t width, height;
    if (!image ||
        ghostty_kitty_graphics_image_get(image, GDATA(WIDTH), &width) != GHOSTTY_SUCCESS ||
        ghostty_kitty_graphics_image_get(image, GDATA(HEIGHT), &height) != GHOSTTY_SUCCESS ||
        ghostty_kitty_graphics_image_get(image, GDATA(FORMAT), &format) != GHOSTTY_SUCCESS ||
        ghostty_kitty_graphics_image_get(image, GDATA(PIXELS), &data) != GHOSTTY_SUCCESS ||
        !valid_image(width, height) ||
        (uint64_t)i->sx + i->sw > width || (uint64_t)i->sy + i->sh > height) return false;
    size_t channels = format == GHOSTTY_KITTY_IMAGE_FORMAT_RGBA ? 4 :
                      format == GHOSTTY_KITTY_IMAGE_FORMAT_RGB ? 3 : 0;
    if (!channels || !data.ptr || (size_t)width * height * channels != data.len) return false;
    *opaque = copy_bgra_crop(data.ptr, width, channels, i, dst);
    return true;
}

#if defined(__linux__) || defined(__APPLE__)
#include "browser.inc"
#endif
