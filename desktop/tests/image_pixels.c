// Build from the repo root with cc -O2 -ffunction-sections -DGHOSTTY_STATIC
// -Ithird_party/ghostty/include desktop/tests/image_pixels.c -Wl,--gc-sections
// -o /tmp/pico-pixels (on macOS use -Wl,-dead_strip instead).
#include <assert.h>
#include "../native/vt.c"

static void test_crop(unsigned width, unsigned channels, unsigned left, int translucent) {
    ImageInfo crop = {.sx=left, .sy=1, .sw=width, .sh=3};
    unsigned stride = width + left + 5;
    size_t bytes = width * crop.sh * 4;
    uint8_t *src = calloc((crop.sh + 2) * stride, channels);
    uint8_t *out = malloc(bytes + 2), *expected = malloc(bytes);
    assert(src && out && expected);
    // Pixels outside the RGBA crop remain fully transparent.
    for (unsigned row = 0; row < crop.sh; row++) {
        for (unsigned col = 0; col < width; col++) {
            unsigned n = row * width + col;
            uint8_t *p = src + ((row + crop.sy) * stride + col + left) * channels;
            p[0] = n * 37; p[1] = n * 11 + 7; p[2] = 255 - n * 29;
            uint8_t a = (int)n == translucent ? 254 : 255;
            if (channels == 4) p[3] = a;
            uint8_t bgra[] = {p[2], p[1], p[0], channels == 4 ? a : 255};
            memcpy(expected + n * 4, bgra, 4);
        }
    }
    out[0] = out[bytes + 1] = 0x45;
    bool opaque = copy_bgra_crop(src, stride, channels, &crop, out + 1);
    assert(opaque == (channels == 3 || translucent < 0));
    assert(out[0] == 0x45 && out[bytes + 1] == 0x45);
    assert(!memcmp(expected, out + 1, bytes));
    free(expected); free(out); free(src);
}

int main(void) {
    for (unsigned w = 1; w <= 65; w++) {
        for (unsigned left = 0; left < 4; left++) {
            test_crop(w, 3, left, -1);
            test_crop(w, 4, left, -1);
            test_crop(w, 4, left, 0);
            test_crop(w, 4, left, 3*w - 1);
            if (w >= 16) test_crop(w, 4, left, w + 15);
        }
    }
    puts("RGB and RGBA crop tests passed");
}
