// One libghostty terminal + incremental render cache per SSH tab.
#include "../../../../shared/clipboard.h"
#include <jni.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum {
    HEADER = 4, STRIDE = 5,
    BOLD = 1, ITALIC = 2, UNDERLINE = 4, STRIKE = 8, SPACER = 16, WIDE = 32,
    MAX_SIDE = 1024, MAX_CELLS = 524288, MAX_REPLY = 1024 * 1024
};

#include "../../../../shared/multiple_cursors.h"

typedef struct Vt {
    GhosttyTerminal terminal;
    const PicoClipboard *clipboard;
    PicoMulti multi;
    GhosttyRenderState render;
    GhosttyRenderStateRowIterator row;
    GhosttyRenderStateRowCells cell;
    GhosttySizeReportSize size;
    jint *frame;
    size_t frame_capacity;
    bool redraw;
    uint8_t *reply;
    size_t reply_len, reply_capacity;
    pthread_mutex_t lock;
    jlong id;
    struct Vt *next;
} Vt;

static const PicoClipboard *pico_clipboard(void *userdata) {
    return ((Vt *)userdata)->clipboard;
}

// Java normally serializes each tab. Numeric handles additionally reject stale
// callbacks after a tab closes, without treating an arbitrary long as a pointer.
static pthread_mutex_t registry_lock = PTHREAD_MUTEX_INITIALIZER;
static Vt *sessions;
static uint64_t next_id;

static Vt *acquire(jlong id) {
    pthread_mutex_lock(&registry_lock);
    Vt *v = sessions;
    while (v && v->id != id) v = v->next;
    if (v) pthread_mutex_lock(&v->lock);
    pthread_mutex_unlock(&registry_lock);
    return v;
}

static void release(Vt *v) {
    pthread_mutex_unlock(&v->lock);
}

static void destroy(Vt *v) {
    if (v->cell) ghostty_render_state_row_cells_free(v->cell);
    if (v->row) ghostty_render_state_row_iterator_free(v->row);
    if (v->render) ghostty_render_state_free(v->render);
    if (v->terminal) ghostty_terminal_free(v->terminal);
    free(v->frame);
    mc_clear(&v->multi);
    free(v->reply);
    pthread_mutex_destroy(&v->lock);
    free(v);
}

static bool valid_grid(jint cols, jint rows) {
    return cols > 0 && rows > 0 && cols <= MAX_SIDE && rows <= MAX_SIDE &&
           cols * rows <= MAX_CELLS;
}

static bool report_size(GhosttyTerminal terminal, void *ctx, GhosttySizeReportSize *out) {
    (void)terminal;
    *out = ((Vt *)ctx)->size;
    return true;
}

static bool report_dark(GhosttyTerminal terminal, void *ctx, GhosttyColorScheme *out) {
    (void)terminal;
    (void)ctx;
    *out = GHOSTTY_COLOR_SCHEME_DARK;
    return true;
}

static void write_pty(GhosttyTerminal terminal, void *ctx, const uint8_t *data, size_t n) {
    (void)terminal;
    Vt *v = ctx;
    // Cap amplification from a peer that floods the parser with queries.
    if (!data || !n || n > MAX_REPLY - v->reply_len) return;
    size_t end = v->reply_len + n;
    if (end > v->reply_capacity) {
        size_t cap = v->reply_capacity ? v->reply_capacity : 256;
        while (cap < end) cap *= 2;
        uint8_t *next = realloc(v->reply, cap);
        if (!next) return;
        v->reply = next;
        v->reply_capacity = cap;
    }
    memcpy(v->reply + v->reply_len, data, n);
    v->reply_len = end;
}

static GhosttyColorRgb rgb(uint32_t color) {
    return (GhosttyColorRgb){ (uint8_t)(color >> 16), (uint8_t)(color >> 8), (uint8_t)color };
}

static jint argb(GhosttyColorRgb c) {
    return (jint)(0xff000000u | ((uint32_t)c.r << 16) | ((uint32_t)c.g << 8) | c.b);
}

#include "graphics.inc"

static bool configure(Vt *v) {
    // kitty/gruvbox_dark.conf. Preserve Ghostty's xterm palette above index 15.
    static const uint32_t theme[16] = {
        0x353535, 0xd73925, 0xa8a521, 0xdfa82a, 0x549699, 0xbf7897, 0x79aa7d, 0xb7a996,
        0xa39586, 0xfe6142, 0xc4c431, 0xfcc73c, 0x94b3a8, 0xdc9aab, 0x9dd08e, 0xefe1bf
    };
    GhosttyColorRgb palette[256], fg = rgb(0xecdbb2), bg = rgb(0x252525);
    ghostty_color_palette_default(palette);
    for (int i = 0; i < 16; ++i) palette[i] = rgb(theme[i]);

    const size_t scrollback = 4 * 1024 * 1024;
    const uint64_t image_bytes = MAX_GRAPHIC_BYTES;
    GhosttyTerminal t = v->terminal;
    if (ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &image_bytes) != GHOSTTY_SUCCESS)
        return false;
    ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_DEVICE_ATTRIBUTES, (const void *)report_device);
    return ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_USERDATA, v) == GHOSTTY_SUCCESS &&
           pico_install_clipboard(t) &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void *)write_pty) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_SIZE, (const void *)report_size) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_SCHEME, (const void *)report_dark) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &scrollback) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_PALETTE, palette) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND, &fg) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND, &bg) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_COLOR_CURSOR, &fg) == GHOSTTY_SUCCESS;
}

JNIEXPORT jlong JNICALL Java_io_pico_android_Vt_create(JNIEnv *env, jclass cls, jint cols, jint rows) {
    (void)env;
    (void)cls;
    if (!valid_grid(cols, rows)) return 0;
    Vt *v = calloc(1, sizeof(*v));
    if (!v) return 0;
    if (pthread_mutex_init(&v->lock, NULL)) {
        free(v);
        return 0;
    }
    v->size = (GhosttySizeReportSize){.columns = cols, .rows = rows, .cell_width = 8, .cell_height = 16};
    v->redraw = true;
    if (ghostty_terminal_new(NULL, &v->terminal, cols, rows) != GHOSTTY_SUCCESS ||
        !configure(v) ||
        ghostty_render_state_new(NULL, &v->render) != GHOSTTY_SUCCESS ||
        ghostty_render_state_row_iterator_new(NULL, &v->row) != GHOSTTY_SUCCESS ||
        ghostty_render_state_row_cells_new(NULL, &v->cell) != GHOSTTY_SUCCESS) {
        destroy(v);
        return 0;
    }
    pthread_mutex_lock(&registry_lock);
    jlong id = (jlong)++next_id;
    v->id = id;
    v->next = sessions;
    sessions = v;
    pthread_mutex_unlock(&registry_lock);
    return id;
}

JNIEXPORT void JNICALL Java_io_pico_android_Vt_free(JNIEnv *env, jclass cls, jlong id) {
    (void)env;
    (void)cls;
    pthread_mutex_lock(&registry_lock);
    Vt **link = &sessions;
    while (*link && (*link)->id != id) link = &(*link)->next;
    Vt *v = *link;
    if (v) *link = v->next;
    pthread_mutex_unlock(&registry_lock);
    if (v) {
        // No new references are possible. Wait for a pending JNI call to exit.
        pthread_mutex_lock(&v->lock);
        release(v);
        destroy(v);
    }
}

#include "clipboard.inc"

JNIEXPORT jbyteArray JNICALL Java_io_pico_android_Vt_feed(
        JNIEnv *env, jclass cls, jlong id, jbyteArray input, jobject view) {
    (void)cls;
    Vt *v = acquire(id);
    if (!v) return NULL;
    jsize length = input ? (*env)->GetArrayLength(env, input) : 0;
    AndroidClipboard context = {.env = env, .view = view};
    const PicoClipboard clipboard = {&context, android_clip_read, android_clip_write};
    v->clipboard = view ? &clipboard : NULL;
    jbyte buf[8192];
    for (jsize pos = 0; pos < length;) {
        jsize n = length - pos;
        if (n > (jsize)sizeof(buf)) n = (jsize)sizeof(buf);
        (*env)->GetByteArrayRegion(env, input, pos, n, buf);
        if ((*env)->ExceptionCheck(env)) break;
        mc_write(&v->multi, v->terminal, v->size, write_pty, v, (const uint8_t *)buf, (size_t)n);
        if ((*env)->ExceptionCheck(env)) break;
        pos += n;
    }
    v->clipboard = NULL;
    free(context.read_buffer);
    if ((*env)->ExceptionCheck(env)) {
        v->reply_len = 0;
        release(v);
        return NULL;
    }
    jbyteArray out = NULL;
    if (v->reply_len) {
        jsize n = (jsize)v->reply_len;
        out = (*env)->NewByteArray(env, n);
        if (out) (*env)->SetByteArrayRegion(env, out, 0, n, (const jbyte *)v->reply);
        v->reply_len = 0;
    }
    release(v);
    return out;
}

JNIEXPORT void JNICALL Java_io_pico_android_Vt_resize(
        JNIEnv *env, jclass cls, jlong id, jint cols, jint rows, jint cw, jint ch) {
    (void)env;
    (void)cls;
    if (!valid_grid(cols, rows) || cw < 1 || ch < 1 || cw > 4096 || ch > 4096) return;
    Vt *v = acquire(id);
    if (!v) return;
    GhosttySizeReportSize old = v->size;
    v->size = (GhosttySizeReportSize){.columns = cols, .rows = rows, .cell_width = cw, .cell_height = ch};
    if (ghostty_terminal_resize(v->terminal, cols, rows, cw, ch) != GHOSTTY_SUCCESS)
        v->size = old;
    mc_resize(&v->multi, old, v->size);
    v->redraw = true;
    release(v);
}

JNIEXPORT void JNICALL Java_io_pico_android_Vt_scroll(JNIEnv *env, jclass cls, jlong id, jint delta) {
    (void)env;
    (void)cls;
    Vt *v = acquire(id);
    if (!v) return;
    GhosttyTerminalScrollViewport behavior = {
        .tag = delta <= -999999 ? GHOSTTY_TERMINAL_SCROLL_VIEWPORT_BOTTOM : GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA,
        .value = {.delta = -(intptr_t)delta}
    };
    ghostty_terminal_scroll_viewport(v->terminal, behavior);
    release(v);
}

JNIEXPORT jint JNICALL Java_io_pico_android_Vt_mode(JNIEnv *env, jclass cls, jlong id, jint mode) {
    (void)env;
    (void)cls;
    if (mode < 0 || mode > 32767) return 0;
    Vt *v = acquire(id);
    if (!v) return 0;
    GhosttyTerminalModeConfig config = {.mode = ghostty_mode_new((uint16_t)mode, false)};
    bool value = ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_MODE, &config) == GHOSTTY_SUCCESS && config.value;
    release(v);
    return value;
}

static bool render_row(Vt *v, jint *dst, const GhosttyRenderStateColors *colors) {
    GhosttyRenderStateRowCells cells = v->cell;
    if (ghostty_render_state_row_get(v->row, GHOSTTY_RENDER_STATE_ROW_DATA_CELLS, &cells) != GHOSTTY_SUCCESS)
        return false;
    for (int x = 0; x < v->size.columns; ++x, dst += STRIDE) {
        if (!ghostty_render_state_row_cells_next(cells)) return false;
        GhosttyCell raw;
        GhosttyCellWide wide;
        GhosttyStyle style;
        if (ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW, &raw) != GHOSTTY_SUCCESS ||
            ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, &wide) != GHOSTTY_SUCCESS ||
            ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE, &style) != GHOSTTY_SUCCESS)
            return false;
        uint32_t cp[2] = {0};
        GhosttyCodepointBuffer grapheme = {.ptr = cp, .cap = 2};
        GhosttyResult rc = ghostty_render_state_row_cells_get(cells,
            GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_BUF, &grapheme);
        if (rc != GHOSTTY_SUCCESS && rc != GHOSTTY_OUT_OF_SPACE) return false;

        GhosttyColorRgb fg, bg;
        if (ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_FG_COLOR, &fg) != GHOSTTY_SUCCESS)
            fg = colors->foreground;
        if (ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_BG_COLOR, &bg) != GHOSTTY_SUCCESS)
            bg = colors->background;
        GhosttyStyleFlags f = style.flags;
        if (f & GHOSTTY_STYLE_FLAG_INVERSE) {
            GhosttyColorRgb tmp = fg;
            fg = bg;
            bg = tmp;
        }
        if (f & GHOSTTY_STYLE_FLAG_FAINT) {
            fg = (GhosttyColorRgb){(fg.r + bg.r) / 2, (fg.g + bg.g) / 2, (fg.b + bg.b) / 2};
        }
        if (f & GHOSTTY_STYLE_FLAG_INVISIBLE) {
            fg = bg;
            cp[0] = cp[1] = 0;
        }
        dst[0] = (jint)cp[0];
        dst[1] = argb(fg);
        dst[2] = argb(bg);
        dst[3] = ((f & GHOSTTY_STYLE_FLAG_BOLD) ? BOLD : 0) |
                 ((f & GHOSTTY_STYLE_FLAG_ITALIC) ? ITALIC : 0) |
                 (GHOSTTY_STYLE_UNDERLINE(style) ? UNDERLINE : 0) |
                 ((f & GHOSTTY_STYLE_FLAG_STRIKETHROUGH) ? STRIKE : 0) |
                 (wide == GHOSTTY_CELL_WIDE_WIDE ? WIDE : 0) |
                 ((wide == GHOSTTY_CELL_WIDE_SPACER_TAIL || wide == GHOSTTY_CELL_WIDE_SPACER_HEAD) ? SPACER : 0);
        dst[4] = (jint)cp[1];
    }
    return true;
}

static PicoSample mc_sample(const void *cells, size_t i) {
    const jint *cell = (const jint *)cells + HEADER + i * STRIDE;
    return (PicoSample){cell[3], cell[1], cell[2]};
}

static bool render_frame(Vt *v, size_t count) {
    if (count > v->frame_capacity) {
        jint *frame = realloc(v->frame, count * sizeof(*frame));
        if (!frame) return false;
        v->frame = frame;
        v->frame_capacity = count;
        v->redraw = true;
    }
    if (ghostty_render_state_update(v->render, v->terminal) != GHOSTTY_SUCCESS) return false;
    uint16_t cols, rows;
    GhosttyRenderStateCursor cursor = GHOSTTY_INIT_SIZED(GhosttyRenderStateCursor);
    GhosttyRenderStateColors colors = GHOSTTY_INIT_SIZED(GhosttyRenderStateColors);
    if (ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_COLS, &cols) != GHOSTTY_SUCCESS ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_ROWS, &rows) != GHOSTTY_SUCCESS ||
        cols != v->size.columns || rows != v->size.rows ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_CURSOR, &cursor) != GHOSTTY_SUCCESS ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_COLORS, &colors) != GHOSTTY_SUCCESS ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR, &v->row) != GHOSTTY_SUCCESS)
        return false;

    bool visible = cursor.visible && cursor.viewport_has_value && cursor.viewport_x < cols && cursor.viewport_y < rows;
    v->frame[0] = visible ? (jint)cursor.viewport_x : -1;
    v->frame[1] = visible ? (jint)cursor.viewport_y : -1;
    v->frame[2] = cursor.visual_style == GHOSTTY_CURSOR_STYLE_BAR ? 1 :
                  cursor.visual_style == GHOSTTY_CURSOR_STYLE_UNDERLINE ? 2 : 0;
    uint64_t generation = 0;
    ghostty_render_state_get(v->render,GHOSTTY_RENDER_STATE_DATA_IMAGE_PLACEMENTS_GENERATION,&generation);
    v->frame[3] = (jint)generation;

    if (v->redraw) {
        GhosttyRenderStateDirty all = GHOSTTY_RENDER_STATE_DIRTY_FULL;
        if (ghostty_render_state_set(v->render, GHOSTTY_RENDER_STATE_OPT_DIRTY, &all) != GHOSTTY_SUCCESS)
            return false;
    }
    uint16_t y;
    size_t rendered = 0;
    while (ghostty_render_state_row_iterator_next_dirty(v->row, &y)) {
        if (y >= rows || !render_row(v, v->frame + HEADER + (size_t)y * cols * STRIDE, &colors)) return false;
        ++rendered;
    }
    if (v->redraw && rendered != rows) return false;
    if (ghostty_render_state_clean(v->render) != GHOSTTY_SUCCESS) return false;
    if (!mc_prepare(&v->multi, v->terminal, v->size, v->frame[0], v->frame[1],
                    v->frame[2], v->frame, mc_sample)) return false;
    if (v->multi.used) v->frame[2] |= 4;
    v->redraw = false;
    return true;
}

JNIEXPORT jint JNICALL Java_io_pico_android_Vt_snapshot(JNIEnv *env, jclass cls, jlong id, jintArray cells) {
    (void)cls;
    if (!cells) return 0;
    Vt *v = acquire(id);
    if (!v) return 0;
    jint delay=step_animation(v);
    size_t count = HEADER + (size_t)v->size.columns * v->size.rows * STRIDE;
    if ((size_t)(*env)->GetArrayLength(env, cells) >= count) {
        if (render_frame(v, count))
            (*env)->SetIntArrayRegion(env, cells, 0, (jsize)count, v->frame);
        else
            v->redraw = true;
    }
    release(v);
    return delay;
}

// Called under Vt's snapshot lock only when bit 2 of the cursor shape is set.
JNIEXPORT jintArray JNICALL Java_io_pico_android_Vt_cursors(JNIEnv *env, jclass cls, jlong id) {
    (void)cls;
    Vt *v = acquire(id);
    if (!v) return NULL;
    _Static_assert(sizeof(PicoExtra) == 4 * sizeof(jint), "cursor layout");
    jsize n = (jsize)(v->multi.used * 4);
    jintArray result = (*env)->NewIntArray(env, n);
    if (result && n) (*env)->SetIntArrayRegion(env, result, 0, n, (const jint *)v->multi.view);
    release(v);
    return result;
}
