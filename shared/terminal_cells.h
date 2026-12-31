// Bulk libghostty row reader shared by the desktop and Android renderers.
// Cache only fields derived from the raw value. Palette entries, style IDs'
// meanings and combining characters can change even when the value is equal.
#pragma once
#include <ghostty/vt.h>
#include <stdbool.h>
#include <stdint.h>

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

typedef struct {
    GhosttyCellsView raw;
    GhosttyRenderStateRowCells cells;
    const GhosttyRenderStateColors *colors;
    PicoCells *cache;
    // Adjacent text cells in one row share the page's style table.
    int style;
    PicoPaint paint;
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
    if (!text && x && row->raw.ptr[x - 1] == raw) return cell;
    if (!text || cell->style != row->style) {
        if (!pico_load_paint(row, x)) return NULL;
        row->style = text ? (int)cell->style : -1;
    } else if (cell->tag_plus_one == 1 + GHOSTTY_CELL_CONTENT_CODEPOINT_GRAPHEME &&
               ghostty_render_state_row_cells_select(row->cells, x) != GHOSTTY_SUCCESS) return NULL;
    return cell;
}

static inline bool pico_cluster(const PicoCell *cell) {
    return cell->tag_plus_one == 1 + GHOSTTY_CELL_CONTENT_CODEPOINT_GRAPHEME;
}
