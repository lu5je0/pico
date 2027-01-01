// Build from the repo root with cc -O2 -ffunction-sections -DGHOSTTY_STATIC
// -Ithird_party/ghostty/include desktop/tests/image_pixels.c -Wl,--gc-sections
// -o /tmp/pico-pixels (on macOS use -Wl,-dead_strip instead).
#include <assert.h>
#include "../native/vt.c"
#include "../../shared/kitty_base64.c"

// The vector decoder returns a prefix length in input bytes. Zig handles
// the remainder and padding. Exercise the same vectors on AVX2 and NEON.
static void test_base64_prefix(void) {
    static const char alphabet[] =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    uint8_t input[260], output[194], expected[192];
    uint8_t *src = input + 1, *dst = output + 1;
    for (size_t i = 0; i < 64; ++i) {
        unsigned bits = 0;
        for (size_t k = 0; k < 4; k++) {
            unsigned sextet = (i + 17*k) % 64;
            src[i*4+k] = alphabet[sextet];
            bits = (bits << 6) | sextet;
        }
        expected[i*3] = bits >> 16;
        expected[i*3+1] = bits >> 8;
        expected[i*3+2] = bits;
    }
    for (size_t len = 0; len <= 256; len += 4) {
        memset(output, 0xa5, sizeof(output));
        size_t n = pico_kitty_base64(src, dst, len);
        assert(n <= len && n % 4 == 0);
        assert(!memcmp(expected, dst, n/4*3));
        assert(output[0] == 0xa5 && dst[len/4*3] == 0xa5);
    }
    size_t bulk = pico_kitty_base64(src, dst, 256);
    for (size_t i = 0; i < bulk; ++i) {
        uint8_t orig = src[i];
        for (unsigned c = 0; c <= 255; ++c) {
            if (memchr(alphabet, c, 64)) continue;
            src[i] = c;
            assert(pico_kitty_base64(src, dst, 256) == SIZE_MAX);
        }
        src[i] = orig;
    }
}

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

// Both texture formats use the same source bytes, including padded, unaligned
// rows and alpha values that cross a vector boundary.
static void test_texture(unsigned width, unsigned channels, PicoPixelFormat format) {
    const size_t pitch = width * channels + 3, stride = width * 4 + 7;
    const unsigned rows = 5;
    uint8_t *src = malloc(pitch * rows), *buf = malloc(stride * rows);
    uint8_t *ref = malloc(stride * rows);
    assert(src && buf && ref);
    memset(buf, 0xba, stride * rows);
    memset(ref, 0xba, stride * rows);
    for (size_t i = 0; i < pitch * rows; i++) src[i] = i * 53 + 47;
    bool opaque = true;
    for (size_t y = 0; y < rows; y++)
        opaque &= pico_pixel_tail(src + pitch*y + 3, ref + stride*y + 7, width, channels, format);
    assert(opaque == pico_copy_pixels(src+3, pitch, channels, width, rows, buf+7, stride, format));
    assert(!memcmp(ref, buf, stride * rows));
    free(src); free(buf); free(ref);
}

static void test_alpha(void) {
    uint8_t src[256*4], out[256*4];
    for (unsigned a = 0; a < 256; a++) {
        for (unsigned v = 0; v < 256; v++) {
            src[v*4] = v; src[v*4+1] = 255-v; src[v*4+2] = 127; src[v*4+3] = a;
        }
        assert(pico_copy_pixels(src, sizeof(src), 4, 256, 1, out, sizeof(out),
                                PICO_PREMULTIPLIED_RGBA) == (a == 255));
        for (unsigned v = 0; v < 256; v++) {
            for (unsigned k = 0; k < 3; k++)
                assert(out[v*4+k] == (src[v*4+k] * a + 127) / 255);
            assert(out[v*4+3] == a);
        }
    }
}

static void test_vt_allocations(void) {
    PawVt v = {0};
    uint8_t *p = vt_alloc(&v, 128, 0, 0);
    assert(p && v.allocated == 128);
    p[0] = 42;
    p = vt_remap(&v, p, 128, 0, 8192, 0);
    assert(p && p[0] == 42 && v.allocated == 8192);
    assert(!vt_remap(&v, p, 8192, 0, MAX_IMAGE_BYTES + 1, 0));
    assert(p[0] == 42 && v.allocated == 8192);
    p = vt_remap(&v, p, 8192, 0, 32, 0);
    assert(p && p[0] == 42 && v.allocated == 32);
    vt_free(&v, p, 32, 0, 0);
    assert(v.allocated == 0);
}

int main(void) {
    test_base64_prefix();
    test_vt_allocations();
    test_alpha();
    ImageInfo bad = {.sx=UINT32_MAX, .sw=1, .sh=1};
    assert(!pico_image_fits(&bad, 80, 40));
    assert(!valid_image(8192,8192));
    for (unsigned w = 1; w <= 65; w++) {
        for (unsigned ch = 1; ch <= 4; ch++) {
            test_texture(w, ch, PICO_BGRA);
            test_texture(w, ch, PICO_PREMULTIPLIED_RGBA);
        }
        for (unsigned left = 0; left < 4; left++) {
            test_crop(w, 3, left, -1);
            test_crop(w, 4, left, -1);
            test_crop(w, 4, left, 0);
            test_crop(w, 4, left, 3*w - 1);
            if (w >= 16) test_crop(w, 4, left, w + 15);
        }
    }
    puts("Kitty Base64, allocator, crop, pitch, channel and premultiplied alpha tests passed");
}
