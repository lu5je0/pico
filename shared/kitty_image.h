// libghostty owns the image bytes. Use these views only inside one VT read.
#pragma once
#include <ghostty/vt.h>
#include "image_pixels.h"

// Callers supply the image budget for their device class. The decoded
// dimensions, crop checks and pixel conversion use the same limit.
enum { MAX_IMAGE_BYTES=PICO_IMAGE_BUDGET, MAX_IMAGE_SIDE=8192, MAX_PLACEMENTS=2048 };

// Read-only hint from kitty-direct.patch, including gaps between m=1 chunks.
bool pico_kitty_receiving(GhosttyTerminal terminal);

// Also the desktop FFI layout. x and y are signed viewport pixel offsets.
typedef struct {
    uint64_t generation;
    uint32_t id;
    int32_t x, y, z;
    uint32_t width, height, sx, sy, sw, sh;
} ImageInfo;

typedef struct {
    const uint8_t *data;
    uint32_t width, height;
    unsigned channels;
} PicoImagePixels;

static inline bool valid_image(uint32_t width, uint32_t height) {
    return width && height && width <= MAX_IMAGE_SIDE && height <= MAX_IMAGE_SIDE &&
           (uint64_t)width * height * 4 <= MAX_IMAGE_BYTES;
}

static inline bool pico_image_fits(const ImageInfo *i, uint32_t width, uint32_t height) {
    return valid_image(width,height) && i->sw && i->sh &&
           (uint64_t)i->sx + i->sw <= width && (uint64_t)i->sy + i->sh <= height;
}

#define IDATA(k) GHOSTTY_RENDER_STATE_IMAGE_DATA_##k
static inline bool pico_next_image(GhosttyRenderStateImageIterator iter, unsigned *remaining,
                                   GhosttySizeReportSize size, ImageInfo *i, GhosttyImageLayer *layer) {
    static const GhosttyRenderStateImageData keys[] = {
        IDATA(PROTOCOL), IDATA(IMAGE_ID), IDATA(IMAGE_GENERATION), IDATA(LAYER), IDATA(Z),
        IDATA(VIEWPORT_COL), IDATA(VIEWPORT_ROW), IDATA(CELL_OFFSET_X), IDATA(CELL_OFFSET_Y),
        IDATA(PIXEL_WIDTH), IDATA(PIXEL_HEIGHT), IDATA(SOURCE_X), IDATA(SOURCE_Y),
        IDATA(SOURCE_WIDTH), IDATA(SOURCE_HEIGHT)
    };
    while (*remaining && ghostty_render_state_image_iterator_next(iter)) {
        (*remaining)--;
        GhosttyImageProtocol protocol;
        int32_t col, row;
        uint32_t dx, dy;
        void *values[] = {&protocol, &i->id, &i->generation, layer, &i->z, &col, &row, &dx, &dy,
                          &i->width, &i->height, &i->sx, &i->sy, &i->sw, &i->sh};
        if (ghostty_render_state_image_get_multi(iter, sizeof(keys)/sizeof(keys[0]),
                keys, values, NULL) != GHOSTTY_SUCCESS || protocol != GHOSTTY_IMAGE_PROTOCOL_KITTY)
            continue;
        int64_t x = (int64_t)col * size.cell_width + dx;
        int64_t y = (int64_t)row * size.cell_height + dy;
        if (!size.cell_width || !size.cell_height || !i->width || !i->height ||
            !valid_image(i->sw, i->sh) || i->width > 32768 || i->height > 32768 ||
            x >= (int64_t)size.columns * size.cell_width || y >= (int64_t)size.rows * size.cell_height ||
            x + i->width <= 0 || y + i->height <= 0) continue;
        i->x = (int32_t)x;
        i->y = (int32_t)y;
        return true;
    }
    return false;
}
#undef IDATA

#define GDATA(k) GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_##k
static inline bool pico_image_size(GhosttyKittyGraphicsImage image, uint32_t *w, uint32_t *h) {
    return image &&
        ghostty_kitty_graphics_image_get(image, GDATA(WIDTH), w) == GHOSTTY_SUCCESS &&
        ghostty_kitty_graphics_image_get(image, GDATA(HEIGHT), h) == GHOSTTY_SUCCESS &&
        valid_image(*w, *h);
}

static inline bool pico_read_image(GhosttyKittyGraphics g, uint32_t id, PicoImagePixels *out) {
    GhosttyKittyGraphicsImage image = g ? ghostty_kitty_graphics_image(g, id) : NULL;
    GhosttyKittyImageFormat format;
    GhosttyString data = {0};
    if (!pico_image_size(image, &out->width, &out->height) ||
        ghostty_kitty_graphics_image_get(image, GDATA(FORMAT), &format) != GHOSTTY_SUCCESS ||
        ghostty_kitty_graphics_image_get(image, GDATA(PIXELS), &data) != GHOSTTY_SUCCESS) return false;
    switch (format) {
        case GHOSTTY_KITTY_IMAGE_FORMAT_RGBA: out->channels = 4; break;
        case GHOSTTY_KITTY_IMAGE_FORMAT_RGB: out->channels = 3; break;
        case GHOSTTY_KITTY_IMAGE_FORMAT_GRAY_ALPHA: out->channels = 2; break;
        case GHOSTTY_KITTY_IMAGE_FORMAT_GRAY: out->channels = 1; break;
        default: return false;
    }
    out->data = data.ptr;
    return data.ptr && (size_t)out->width * out->height * out->channels == data.len;
}
#undef GDATA
