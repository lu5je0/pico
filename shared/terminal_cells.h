// Bulk libghostty row reader shared by the desktop and Android renderers.
// Raw cell values do not include resolved colors or combining characters.
#pragma once
#include <ghostty/vt.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// Narrow the half-open span of a resolved row. Only skip complete groups
// with exactly equal bytes. Callers must exclude cells with external text.
static inline void pico_row_span(const void *before, const void *after,
        size_t stride, uint16_t cols, uint16_t span[2]) {
    const uint8_t *a = before, *b = after;
    enum { STEP = 8 };
    uint16_t lo = 0, hi = cols;
    while (hi - lo >= STEP &&
           !memcmp(a + lo * stride, b + lo * stride, STEP * stride)) lo += STEP;
    while (hi - lo >= STEP &&
           !memcmp(a + (hi - STEP) * stride, b + (hi - STEP) * stride, STEP * stride)) hi -= STEP;
    if (hi - lo < STEP && !memcmp(a + lo * stride, b + lo * stride, (hi - lo) * stride)) lo = hi;
    span[0] = lo;
    span[1] = hi;
}

enum { BOLD=1, ITALIC=2, UNDERLINE=4, STRIKE=8, SPACER=16, WIDE=32, WRAP=64 };

typedef struct {
    int x, y, shape;
    // DECTCEM hides the drawn cursor, not the insertion point used by IMEs.
    uint16_t ime_x, ime_y;
} PicoCursor;

// CUP and pending wrap can leave the VT cursor on the tail of a wide
// glyph. Normalize only the drawing coordinate, never the PTY position.
static inline PicoCursor pico_cursor(const GhosttyRenderStateCursor *c, uint16_t cols, uint16_t rows) {
    PicoCursor cursor = {
        .x = -1, .y = -1,
        .shape = c->visual_style == GHOSTTY_CURSOR_STYLE_BAR ? 1 :
                 c->visual_style == GHOSTTY_CURSOR_STYLE_UNDERLINE ? 2 : 0,
        .ime_x = UINT16_MAX, .ime_y = UINT16_MAX,
    };
    if (!c->viewport_has_value || c->viewport_x >= cols || c->viewport_y >= rows) return cursor;
    cursor.ime_x = c->viewport_x;
    cursor.ime_y = c->viewport_y;
    if (c->visible) {
        cursor.x = c->viewport_x - (c->wide_tail && c->viewport_x > 0);
        cursor.y = c->viewport_y;
    }
    return cursor;
}

typedef struct {
    GhosttyCell key;
    uint32_t codepoint;
    GhosttyStyleId style;
    uint8_t flags;
    uint8_t tag_plus_one;
} PicoCell;
typedef struct { PicoCell slot[512]; } PicoCells;

typedef struct {
    uint32_t fg, bg;
    uint8_t flags;
    bool hidden;
} PicoPaint;

// Reusing a row needs an exact match of its raw cells and the current paint
// of each style run. Keep the index small for ordinary text. Rows with
// graphemes, inline backgrounds or more runs use the resolved comparison.
enum { PICO_ROW_RUNS = 8 };
typedef struct {
    uint16_t count, start[PICO_ROW_RUNS];
    bool wrapped;
    PicoPaint paint[PICO_ROW_RUNS];
} PicoRowKey;

typedef struct {
    GhosttyCell *raw;
    PicoRowKey *keys;
    GhosttyRenderStateRowId *ids;
    bool full_update;
} PicoScroll;

static inline void pico_scroll_clear(PicoScroll *s) {
    free(s->raw);
    free(s->keys);
    free(s->ids);
    *s = (PicoScroll){0};
}

// Retain the last raw rows independently of libghostty's dirty bits. A
// program may overwrite an entire row with exactly the same styled text.
static inline bool pico_scroll_begin(PicoScroll *s, GhosttyRenderState render,
        uint16_t cols, uint16_t rows, bool redraw) {
    s->full_update = false;
    if (redraw) pico_scroll_clear(s);
    if (rows < 2 || cols < 24) return true;
    GhosttyRenderStateDirty dirty;
    if (ghostty_render_state_get(render, GHOSTTY_RENDER_STATE_DATA_DIRTY, &dirty)
            != GHOSTTY_SUCCESS) return false;
    if (dirty == GHOSTTY_RENDER_STATE_DIRTY_FALSE) return true;
    if (!s->keys) {
        s->raw = malloc((size_t)cols * rows * sizeof(*s->raw));
        s->keys = calloc(rows, sizeof(*s->keys));
        s->ids = calloc(rows, sizeof(*s->ids));
        if (!s->raw || !s->keys || !s->ids) {
            pico_scroll_clear(s);
            return false;
        }
    }
    s->full_update = dirty == GHOSTTY_RENDER_STATE_DIRTY_FULL;
    return true;
}

typedef struct {
    GhosttyCellsView raw;
    GhosttyRenderStateRowCells cells;
    const GhosttyRenderStateColors *colors;
    PicoCells *cache;
    // Adjacent text cells in one row share the page's style table.
    int style;
    PicoPaint paint;
    PicoRowKey *capture;
    bool moved, unchanged;
} PicoRow;

static inline bool pico_row_begin(PicoRow *row, PicoCells *cache,
        GhosttyRenderStateRowIterator it, GhosttyRenderStateRowCells cells,
        const GhosttyRenderStateColors *colors, uint16_t columns) {
    *row = (PicoRow){.cache=cache, .cells=cells, .colors=colors, .style=-1};
    return ghostty_render_state_row_get(it, GHOSTTY_RENDER_STATE_ROW_DATA_CELLS_RAW,
               &row->raw) == GHOSTTY_SUCCESS && row->raw.ptr && row->raw.len == columns &&
           ghostty_render_state_row_get(it, GHOSTTY_RENDER_STATE_ROW_DATA_CELLS,
               &row->cells) == GHOSTTY_SUCCESS;
}

static inline uint32_t pico_rgb(GhosttyColorRgb c) {
    return ((uint32_t)c.r << 16) | ((uint32_t)c.g << 8) | c.b;
}

static inline bool pico_load_paint(PicoRow *row, uint16_t x) {
    GhosttyRenderStateRowCells cells = row->cells;
    GhosttyStyle style;
    if (ghostty_render_state_row_cells_select(cells, x) != GHOSTTY_SUCCESS ||
        ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE,
                                           &style) != GHOSTTY_SUCCESS) return false;
    GhosttyColorRgb fg, bg;
    if (ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_FG_COLOR, &fg) != GHOSTTY_SUCCESS)
        fg = row->colors->foreground;
    if (ghostty_render_state_row_cells_get(cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_BG_COLOR, &bg) != GHOSTTY_SUCCESS)
        bg = row->colors->background;
    GhosttyStyleFlags f = style.flags;
    if (f & GHOSTTY_STYLE_FLAG_INVERSE) {
        GhosttyColorRgb tmp = fg;
        fg = bg;
        bg = tmp;
    }
    if (f & GHOSTTY_STYLE_FLAG_FAINT)
        fg = (GhosttyColorRgb){(fg.r+bg.r)/2, (fg.g+bg.g)/2, (fg.b+bg.b)/2};
    row->paint.hidden = (f & GHOSTTY_STYLE_FLAG_INVISIBLE) != 0;
    row->paint.bg = pico_rgb(bg);
    row->paint.fg = row->paint.hidden ? row->paint.bg : pico_rgb(fg);
    row->paint.flags = ((f & GHOSTTY_STYLE_FLAG_BOLD) ? BOLD : 0) |
                       ((f & GHOSTTY_STYLE_FLAG_ITALIC) ? ITALIC : 0) |
                       (GHOSTTY_STYLE_UNDERLINE(style) ? UNDERLINE : 0) |
                       ((f & GHOSTTY_STYLE_FLAG_STRIKETHROUGH) ? STRIKE : 0);
    return true;
}

// An identity match suggests an offset, never equality of contents. On
// full viewport updates the first row is visited before any old ID is lost.
static inline bool pico_scroll_offset(PicoScroll *s, GhosttyRenderStateRowIterator it,
        uint16_t y, uint16_t rows, uint16_t *offset) {
    if (!s->full_update) return true;
    GhosttyRenderStateRowId id;
    if (ghostty_render_state_row_get(it, GHOSTTY_RENDER_STATE_ROW_DATA_ID, &id)
            != GHOSTTY_SUCCESS) return false;
    if (y == 0) {
        for (uint16_t n = 1; n < rows; n++) {
            if (!memcmp(&id, &s->ids[n], sizeof(id))) {
                *offset = n;
                break;
            }
        }
    }
    s->ids[y] = id;
    return true;
}

static inline bool pico_match_row(PicoRow *row, const PicoRowKey *key,
        const GhosttyCell *raw, bool wrapped, bool *match) {
    if (!key->count || key->wrapped != wrapped ||
        memcmp(row->raw.ptr, raw, row->raw.len * sizeof(*raw))) return true;
    // Style IDs are page-local and palettes can change without changing IDs.
    for (uint16_t i = 0; i < key->count; i++) {
        if (!pico_load_paint(row, key->start[i])) return false;
        PicoPaint old = key->paint[i];
        if (old.fg != row->paint.fg || old.bg != row->paint.bg ||
            old.flags != row->paint.flags || old.hidden != row->paint.hidden) return true;
    }
    *match = true;
    return true;
}

// Ascending iteration keeps the source intact. A valid destination key
// also proves that overwriting it cannot leak an out-of-line cluster.
static inline bool pico_scroll_row(PicoScroll *s, PicoRow *row, uint16_t y,
        uint16_t offset, bool wrapped, bool compare) {
    if (!s->keys) return true;
    PicoRowKey *key = &s->keys[y];
    // Broad partial rewrites stopped comparing spans. Don't copy every
    // raw cell as well when this frame cannot contain a viewport scroll.
    if (!s->full_update && !compare) {
        key->count = 0;
        return true;
    }
    size_t cols = row->raw.len;
    GhosttyCell *raw = s->raw + y * cols;
    if (key->count && offset && s->full_update &&
        !pico_match_row(row, key + offset, raw + offset * cols, wrapped, &row->moved))
        return false;
    if (row->moved) {
        *key = key[offset];
    } else {
        if (!pico_match_row(row, key, raw, wrapped, &row->unchanged)) return false;
        if (row->unchanged) return true;
        key->count = 0;
        key->wrapped = wrapped;
        row->capture = key;
    }
    memcpy(raw, row->raw.ptr, cols * sizeof(*raw));
    return true;
}

// The caller must consume the result before advancing. For a grapheme cluster
// leave the libghostty iterator on this cell to read the entire current cluster.
static inline const PicoCell *pico_row_cell(PicoRow *row, uint16_t x) {
    GhosttyCell raw = row->raw.ptr[x];
    // Mix style and character bits so colored ASCII runs don't keep evicting
    // each other. The complete opaque value is still checked on every hit.
    uint64_t hash = (raw ^ (raw >> 7)) * UINT64_C(0x9e3779b97f4a7c15);
    PicoCell *cell = &row->cache->slot[hash >> 55];
    if (cell->key != raw || !cell->tag_plus_one) {
        GhosttyCellContentTag tag;
        GhosttyCellWide wide;
        GhosttyStyleId style;
        uint32_t cp;
        if (ghostty_cell_get(raw, GHOSTTY_CELL_DATA_CONTENT_TAG, &tag) != GHOSTTY_SUCCESS ||
            ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, &wide) != GHOSTTY_SUCCESS ||
            ghostty_cell_get(raw, GHOSTTY_CELL_DATA_STYLE_ID, &style) != GHOSTTY_SUCCESS ||
            ghostty_cell_get(raw, GHOSTTY_CELL_DATA_CODEPOINT, &cp) != GHOSTTY_SUCCESS) return NULL;
        *cell = (PicoCell){raw, cp, style, wide == GHOSTTY_CELL_WIDE_WIDE ? WIDE :
            (wide == GHOSTTY_CELL_WIDE_NARROW ? 0 : SPACER), (uint8_t)(tag + 1)};
    }
    // Erased runs can encode their background directly in the raw cell.
    bool text = cell->tag_plus_one == 1 + GHOSTTY_CELL_CONTENT_CODEPOINT ||
                cell->tag_plus_one == 1 + GHOSTTY_CELL_CONTENT_CODEPOINT_GRAPHEME;
    if (cell->tag_plus_one != 1 + GHOSTTY_CELL_CONTENT_CODEPOINT && row->capture) {
        row->capture->count = 0;
        row->capture = NULL;
    }
    if (!text && x && row->raw.ptr[x - 1] == raw) return cell;
    if (!text || cell->style != row->style) {
        if (!pico_load_paint(row, x)) return NULL;
        PicoRowKey *key = row->capture;
        if (key) {
            if (key->count == PICO_ROW_RUNS) {
                key->count = 0;
                row->capture = NULL;
            } else {
                key->start[key->count] = x;
                key->paint[key->count++] = row->paint;
            }
        }
        row->style = text ? (int)cell->style : -1;
    } else if (cell->tag_plus_one == 1 + GHOSTTY_CELL_CONTENT_CODEPOINT_GRAPHEME &&
               ghostty_render_state_row_cells_select(row->cells, x) != GHOSTTY_SUCCESS) return NULL;
    return cell;
}

static inline bool pico_cluster(const PicoCell *cell) {
    return cell->tag_plus_one == 1 + GHOSTTY_CELL_CONTENT_CODEPOINT_GRAPHEME;
}

// Shared layout with desktop/src/terminal/vt.rs. With len == 0, text holds a native
// uint32_t codepoint (zero for blank). Only clusters carry UTF-8 bytes.
// The cell owns extra when a cluster does not fit inline.
typedef struct {
    uint32_t fg, bg;
    uint16_t len;
    uint8_t flags, text[5];
    uint8_t *extra;
} RenderCell;

// Backgrounds are painted separately. A change confined to undecorated
// blanks can move the foreground, but never the underlying grid cells.
// Spacers can supply the second color of a decorated wide glyph.
static inline bool pico_blank(const RenderCell *c) {
    if (c->len || (c->flags & (SPACER | WIDE | UNDERLINE | STRIKE))) return false;
    uint32_t cp;
    memcpy(&cp, c->text, sizeof(cp));
    return !cp || cp == ' ';
}

static inline bool pico_same_ink(const RenderCell *a, const RenderCell *b, uint16_t cols) {
    uint16_t span[2];
    pico_row_span(a, b, sizeof(*a), cols, span);
    for (uint16_t x = span[0]; x < span[1]; x++) {
        if (memcmp(a + x, b + x, sizeof(*a)) &&
            !(pico_blank(a + x) && pico_blank(b + x))) return false;
    }
    return true;
}
