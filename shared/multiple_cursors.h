// Kitty multiple cursors. All coordinates are on the live screen, never in
// scrollback. The VT remains the sole owner of the main cursor and text.
#pragma once
#include <ghostty/vt.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { unsigned space, value; } PicoCursorColor;
// Compact draw list shared by Rust and Android JNI. kind = 0/1/2, bit 2 = wide.
typedef struct { uint32_t cell, kind, ink, fill; } PicoExtra;
typedef struct { uint32_t flags, fg, bg; } PicoSample;
typedef PicoSample (*PicoSampleAt)(const void *, size_t);
typedef struct {
    PicoExtra *view;
    size_t capacity, used;
    uint8_t *shapes;   // row-major protocol shape, allocated on first use
    size_t count;
    PicoCursorColor ink, fill;
    uint8_t pending[8192];
    size_t len;
} PicoMulti;

typedef void (*PicoReply)(GhosttyTerminal, void *, const uint8_t *, size_t);

static void mc_clear(PicoMulti *m) {
    free(m->view);
    m->view = NULL;
    m->capacity = m->used = 0;
    free(m->shapes);
    m->shapes = NULL;
    m->count = 0;
}

static void mc_resize(PicoMulti *m, GhosttySizeReportSize old, GhosttySizeReportSize size) {
    if (!m->count || (size.columns == old.columns && size.rows == old.rows)) return;
    uint8_t *before = m->shapes;
    m->shapes = calloc((size_t)size.columns * size.rows, 1);
    m->count = 0;
    if (m->shapes) {
        for (unsigned y = 0; y < size.rows && y < old.rows; y++)
            for (unsigned x = 0; x < size.columns && x < old.columns; x++) {
                uint8_t shape = before[y * old.columns + x];
                m->shapes[y * size.columns + x] = shape;
                m->count += shape != 0;
            }
        if (!m->count) mc_clear(m);
    }
    free(before);
}

static bool mc_visible(const PicoMulti *m, GhosttyTerminal t) {
    if (!m->count) return false;
    GhosttyTerminalScrollbar bar = {0};
    return ghostty_terminal_get(t, GHOSTTY_TERMINAL_DATA_SCROLLBAR, &bar) == GHOSTTY_SUCCESS &&
           bar.offset + bar.len >= bar.total;
}

// 24-bit RGB with bit 24 reserved for cell-relative reverse video.
static uint32_t mc_rgb(GhosttyTerminal t, PicoCursorColor color, uint32_t normal) {
    if (color.space == 1) return 0x1000000;
    if (color.space == 2) return color.value;
    if (color.space == 5) {
        GhosttyColorRgb palette[256];
        if (ghostty_terminal_get(t, GHOSTTY_TERMINAL_DATA_COLOR_PALETTE, palette) == GHOSTTY_SUCCESS) {
            GhosttyColorRgb c = palette[color.value];
            return (uint32_t)c.r << 16 | (uint32_t)c.g << 8 | c.b;
        }
    }
    return normal;
}

static void mc_format_color(char out[24], PicoCursorColor c) {
    if (c.space == 2)
        snprintf(out, 24, "2:%u:%u:%u", c.value >> 16, (c.value >> 8) & 255, c.value & 255);
    else if (c.space == 5) snprintf(out, 24, "5:%u", c.value);
    else snprintf(out, 24, "%u", c.space);
}

static void mc_query(PicoMulti *m, GhosttyTerminal t, GhosttySizeReportSize size,
                     PicoReply reply, void *ctx, unsigned op) {
    char small[96], *buf = small;
    size_t len;
    if (op == 101) {
        char ink[24], fill[24];
        mc_format_color(ink, m->ink);
        mc_format_color(fill, m->fill);
        len = snprintf(buf, sizeof(small), "\033[>101;30:%s;40:%s q", ink, fill);
    } else {
        size_t cap = m->count * 20 + 16;
        if (cap > MAX_REPLY) cap = MAX_REPLY;
        if (cap > sizeof(small) && !(buf = malloc(cap))) return;
        len = 6;
        memcpy(buf, "\033[>100", len);
        if (m->count) {
            for (unsigned y = 0; y < size.rows; y++) {
                const uint8_t *row = m->shapes + (size_t)y * size.columns;
                for (unsigned x = 0; x < size.columns; x++) {
                    if (!row[x]) continue;
                    unsigned start = x;
                    while (x + 1 < size.columns && row[x+1] == row[start]) x++;
                    int n = start == x
                        ? snprintf(buf+len, cap-len, ";%u:2:%u:%u", row[x], y+1, x+1)
                        : snprintf(buf+len, cap-len, ";%u:4:%u:%u:%u:%u", row[x], y+1, start+1, y+1, x+1);
                    if (n < 0 || (size_t)n + 2 > cap-len) goto done;
                    len += n;
                }
            }
        }
        memcpy(buf+len, " q", 2);
        len += 2;
    }
    reply(t, ctx, (const uint8_t *)buf, len);
done:
    if (buf != small) free(buf);
}

static bool mc_number(const uint8_t **p, const uint8_t *end, unsigned *out) {
    if (*p == end || **p < '0' || **p > '9') return false;
    unsigned n = 0;
    do {
        if (n < 65536) n = n * 10 + (**p - '0');
        (*p)++;
    } while (*p < end && **p >= '0' && **p <= '9');
    *out = n;
    return true;
}

static void mc_region(PicoMulti *m, GhosttySizeReportSize s, unsigned shape, unsigned y,
                      unsigned x, unsigned bottom, unsigned right) {
    if (!shape && x <= 1 && y <= 1 && bottom >= s.rows && right >= s.columns) {
        mc_clear(m);
        return;
    }
    if (!x) x = 1;
    if (!y) y = 1;
    if (bottom > s.rows) bottom = s.rows;
    if (right > s.columns) right = s.columns;
    if (x > right || y > bottom || (!shape && !m->count)) return;
    if (!m->shapes) {
        m->shapes = calloc((size_t)s.columns * s.rows, 1);
        if (!m->shapes) return;
    }
    for (unsigned r = y-1; r < bottom; r++) {
        uint8_t *row = m->shapes + (size_t)r * s.columns;
        for (unsigned c = x-1; c < right; c++) {
            m->count -= row[c] != 0;
            row[c] = (uint8_t)shape;
            m->count += shape != 0;
        }
    }
    if (!m->count) mc_clear(m);
}

static void mc_group(PicoMulti *m, GhosttyTerminal t, GhosttySizeReportSize size,
                     unsigned op, const uint8_t *p, const uint8_t *end) {
    unsigned type, v[4] = {0};
    if (!mc_number(&p, end, &type)) return;
    if (op == 30 || op == 40) {
        unsigned need = type == 2 ? 3 : type == 5 ? 1 : 0;
        if (!need && type > 1) return;
        unsigned value = 0;
        for (unsigned i = 0; i < need; i++) {
            if (p == end || *p++ != ':' || !mc_number(&p, end, v) || *v > 255) return;
            value = (value << 8) | *v;
        }
        if (p == end) *(op == 30 ? &m->ink : &m->fill) = (PicoCursorColor){type, value};
    } else if (op <= 3 || op == 29) {
        if (!type && p == end) {
            uint16_t x = 0, y = 0;
            ghostty_terminal_get(t, GHOSTTY_TERMINAL_DATA_CURSOR_X, &x);
            ghostty_terminal_get(t, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &y);
            mc_region(m, size, op, y+1, x+1, y+1, x+1);
        } else if (type == 4 && p == end) {
            mc_region(m, size, op, 1, 1, size.rows, size.columns);
        } else if (type == 2 || type == 4) {
            while (p < end) {
                for (unsigned i = 0; i < type; i++)
                    if (p == end || *p++ != ':' || !mc_number(&p, end, &v[i])) return;
                mc_region(m, size, op, v[0], v[1], type == 2 ? v[0] : v[2], type == 2 ? v[1] : v[3]);
            }
        }
    }
}

static void mc_command(PicoMulti *m, GhosttyTerminal t, GhosttySizeReportSize size,
                       PicoReply reply, void *ctx, const uint8_t *p, const uint8_t *end) {
    if (p == end) {
        static const uint8_t support[] = "\033[>1;2;3;29;30;40;100;101 q";
        reply(t, ctx, support, sizeof(support)-1);
        return;
    }
    unsigned op;
    if (!mc_number(&p, end, &op)) return;
    if (p == end && (op == 100 || op == 101)) {
        mc_query(m, t, size, reply, ctx, op);
        return;
    }
    while (p < end && *p++ == ';') {
        const uint8_t *next = memchr(p, ';', (size_t)(end-p));
        if (!next) next = end;
        mc_group(m, t, size, op, p, next);
        p = next;
    }
}

// With no extra cursors or custom colors, only ESC [ > can change our
// state. Search for the rare '>' rather than parsing every SGR. Leave
// a trailing ESC or ESC [ for the same partial-sequence handling below.
static const uint8_t *mc_next(const PicoMulti *m, const uint8_t *p, const uint8_t *end) {
    if (m->count || m->ink.space || m->fill.space)
        return memchr(p, 27, (size_t)(end-p));

    while (end-p >= 3) {
        const uint8_t *gt = memchr(p+2, '>', (size_t)(end-p-2));
        if (!gt) break;
        if (gt[-2] == 27 && gt[-1] == '[') return gt-2;
        p = gt+1;
    }
    if (end-p >= 2 && end[-2] == 27 && end[-1] == '[') return end-2;
    if (end > p && end[-1] == 27) return end-1;
    return NULL;
}

// Copy only an unfinished candidate across reads. Pass ordinary VT data to
// libghostty in batches. Flush preceding bytes before queries, so cursor
// coordinates, palette changes and replies (especially DA1) stay in order.
static void mc_write(PicoMulti *m, GhosttyTerminal t, GhosttySizeReportSize size,
                     PicoReply reply, void *ctx, const uint8_t *data, size_t len) {
    const uint8_t *p = data, *end = data + len, *base = p;
    while (p < end) {
        size_t prefix = m->len;
        const uint8_t *start = p;
        if (!prefix) {
            start = mc_next(m, p, end);
            if (!start) break;
            p = start + 1;
            m->pending[m->len++] = 27;
        }
        uint8_t *s = m->pending;
        bool done = false;
        while (p < end && m->len < sizeof(m->pending)) {
            if (*p == 27) { done = true; break; }
            uint8_t b = *p++;
            s[m->len++] = b;
            if (m->len == 2 ? b != '[' :
                ((b < 32 || b >= 64) || (m->len == 3 && b != '>' && !m->count && b != '!'))) {
                done = true;
                break;
            }
        }
        size_t n = m->len;
        if (!done && n < sizeof(m->pending)) {
            if (start > base) ghostty_terminal_vt_write(t, base, (size_t)(start-base));
            return;
        }
        m->len = 0;
        bool command = n >= 5 && s[2] == '>' && s[n-2] == ' ' && s[n-1] == 'q';
        bool reset = (n == 2 && s[1] == 'c') || (n == 4 && !memcmp(s+2, "!p", 2));
        bool ed = (n == 4 && (s[2] == '2' || s[2] == '3') && s[3] == 'J') ||
                  (n == 5 && !memcmp(s+2, "22J", 3));
        bool mode = m->count && n >= 4 && s[2] == '?' && (s[n-1] == 'h' || s[n-1] == 'l');
        if (!prefix && !command && !mode && !reset && !ed) continue;
        if (start > base) ghostty_terminal_vt_write(t, base, (size_t)(start-base));
        if (command) {
            mc_command(m, t, size, reply, ctx, s+3, s+n-2);
        } else {
            GhosttyTerminalScreen before = 0, after = 0;
            if (mode) ghostty_terminal_get(t, GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN, &before);
            ghostty_terminal_vt_write(t, s, n);
            if (mode) ghostty_terminal_get(t, GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN, &after);
            if (reset || ed || before != after) mc_clear(m);
            if (reset) m->ink = m->fill = (PicoCursorColor){0};
        }
        base = p;
    }
    if (end > base) ghostty_terminal_vt_write(t, base, (size_t)(end-base));
}

static bool mc_prepare(PicoMulti *m, GhosttyTerminal t, GhosttySizeReportSize size,
                       int main_x, int main_y, unsigned shape, const void *cells, PicoSampleAt sample) {
    m->used = 0;
    if (!mc_visible(m, t)) return true;
    if (m->capacity < m->count) {
        PicoExtra *next = realloc(m->view, m->count * sizeof(*next));
        if (!next) return false;
        m->view = next;
        m->capacity = m->count;
    }
    uint32_t ink = mc_rgb(t, m->ink, 0x191919), fill = mc_rgb(t, m->fill, 0xecdbb2);
    size_t n = (size_t)size.columns * size.rows;
    for (size_t i = 0; i < n; ++i) {
        unsigned type = m->shapes[i];
        if (!type) continue;
        size_t lead = i;
        PicoSample c = sample(cells, i);
        if ((c.flags & SPACER) && i % size.columns && (sample(cells, i-1).flags & WIDE)) {
            if (m->shapes[i-1]) continue;
            c = sample(cells, --lead);
        }
        int x = (int)(lead % size.columns), y = (int)(lead / size.columns);
        bool wide = (c.flags & WIDE) && x+1 < size.columns;
        if (y == main_y && (x == main_x || (wide && x+1 == main_x))) continue;
        unsigned kind = type == 29 ? shape : type-1;
        m->view[m->used++] = (PicoExtra){
            (uint32_t)lead, kind | (wide ? 4u : 0u),
            (fill == 0x1000000 || ink == 0x1000000) ? c.bg & 0xffffff : ink,
            fill == 0x1000000 ? c.fg & 0xffffff : fill
        };
    }
    return true;
}
