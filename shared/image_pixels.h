// Convert a validated libghostty crop into the target texture's byte layout.
// Both pitches are in bytes. No vector load may cross a source row boundary.
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>

typedef enum { PICO_BGRA, PICO_PREMULTIPLIED_RGBA } PicoPixelFormat;

static inline uint8_t pico_premul(unsigned c, unsigned a) {
    return (uint8_t)((c * a + 127) / 255);
}

// The reference implementation also handles the last partial vector of each row.
static inline bool pico_pixel_tail(const uint8_t *src, uint8_t *restrict dst, size_t n,
                                   unsigned channels, PicoPixelFormat format) {
    uint8_t alpha = 255;
    for (size_t i = 0; i < n; i++, src += channels, dst += 4) {
        unsigned a = channels % 2 ? 255 : src[channels-1];
        unsigned r = src[0], g = channels < 3 ? r : src[1], b = channels < 3 ? r : src[2];
        if (format == PICO_BGRA) {
            dst[0] = b; dst[1] = g; dst[2] = r;
        } else {
            dst[0] = pico_premul(r,a); dst[1] = pico_premul(g,a); dst[2] = pico_premul(b,a);
        }
        dst[3] = a;
        alpha &= a;
    }
    return alpha == 255;
}

#if defined(__aarch64__) && defined(__ARM_NEON)
#include <arm_neon.h>

// Rounded division by 255, identical to pico_premul for all byte pairs.
static inline uint8x8_t pico_premul8(uint8x8_t c, uint8x8_t a) {
    uint16x8_t x = vaddq_u16(vmull_u8(c, a), vdupq_n_u16(128));
    return vshrn_n_u16(vsraq_n_u16(x, x, 8), 8);
}

static inline bool pico_neon_row(const uint8_t *src, uint8_t *restrict dst, size_t n,
                                 unsigned channels, PicoPixelFormat format) {
    uint8x16_t alpha = vdupq_n_u8(255);
    for (; n >= 16; n -= 16, src += 16 * channels, dst += 64) {
        uint8x16x4_t v;
        if (channels == 4) {
            v = vld4q_u8(src);
            alpha = vandq_u8(alpha, v.val[3]);
            if (format == PICO_PREMULTIPLIED_RGBA && vminvq_u8(v.val[3]) != 255) {
                for (unsigned i = 0; i < 3; i++) {
                    v.val[i] = vcombine_u8(
                        pico_premul8(vget_low_u8(v.val[i]), vget_low_u8(v.val[3])),
                        pico_premul8(vget_high_u8(v.val[i]), vget_high_u8(v.val[3])));
                }
            }
        } else {
            uint8x16x3_t rgb = vld3q_u8(src);
            v = (uint8x16x4_t){{rgb.val[0], rgb.val[1], rgb.val[2], vdupq_n_u8(255)}};
        }
        if (format == PICO_BGRA) {
            uint8x16_t r = v.val[0]; v.val[0] = v.val[2]; v.val[2] = r;
        }
        vst4q_u8(dst, v);
    }
    return pico_pixel_tail(src, dst, n, channels, format) && vminvq_u8(alpha) == 255;
}
#elif defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__))
#include <immintrin.h>
#define PICO_AVX2 __attribute__((target("avx2")))

static PICO_AVX2 inline __m256i pico_premul16(__m256i c, __m256i a) {
    __m256i x = _mm256_add_epi16(_mm256_mullo_epi16(c,a), _mm256_set1_epi16(128));
    return _mm256_srli_epi16(_mm256_add_epi16(x, _mm256_srli_epi16(x,8)),8);
}

static PICO_AVX2 bool pico_avx2_row(const uint8_t *src, uint8_t *restrict dst, size_t n,
                                    unsigned channels, PicoPixelFormat format) {
    const __m256i mask = _mm256_set1_epi32((int)0xff000000);
    __m256i alpha = mask;
    if (channels == 4) {
        const __m256i swap = _mm256_broadcastsi128_si256(
            _mm_setr_epi8(2,1,0,3, 6,5,4,7, 10,9,8,11, 14,13,12,15));
        for (; n >= 8; n -= 8, src += 32, dst += 32) {
            __m256i v = _mm256_loadu_si256((const __m256i *)src);
            alpha = _mm256_and_si256(alpha, v);
            if (format == PICO_BGRA) {
                v = _mm256_shuffle_epi8(v, swap);
            } else if (!_mm256_testc_si256(v, mask)) {
                // Multiply RGB by the pixel alpha and preserve A by multiplying it by 255.
                __m256i a = _mm256_or_si256(mask, _mm256_shuffle_epi8(v,
                    _mm256_broadcastsi128_si256(_mm_setr_epi8(3,3,3,3, 7,7,7,7, 11,11,11,11, 15,15,15,15))));
                __m256i zero = _mm256_setzero_si256();
                v = _mm256_packus_epi16(
                    pico_premul16(_mm256_unpacklo_epi8(v,zero), _mm256_unpacklo_epi8(a,zero)),
                    pico_premul16(_mm256_unpackhi_epi8(v,zero), _mm256_unpackhi_epi8(a,zero)));
            }
            _mm256_storeu_si256((__m256i *)dst, v);
        }
    } else {
        const __m256i expand = _mm256_broadcastsi128_si256(format == PICO_BGRA
            ? _mm_setr_epi8(2,1,0,-1, 5,4,3,-1, 8,7,6,-1, 11,10,9,-1)
            : _mm_setr_epi8(0,1,2,-1, 3,4,5,-1, 6,7,8,-1, 9,10,11,-1));
        for (; n >= 16; n -= 16, src += 48, dst += 64) {
            // Four 12-byte groups from exactly three loads, including the last group.
            __m128i a = _mm_loadu_si128((const __m128i *)src);
            __m128i b = _mm_loadu_si128((const __m128i *)(src+16));
            __m128i c = _mm_loadu_si128((const __m128i *)(src+32));
            __m256i lo = _mm256_set_m128i(_mm_alignr_epi8(b,a,12), a);
            __m256i hi = _mm256_set_m128i(_mm_srli_si128(c,4), _mm_alignr_epi8(c,b,8));
            _mm256_storeu_si256((__m256i *)dst, _mm256_or_si256(mask, _mm256_shuffle_epi8(lo, expand)));
            _mm256_storeu_si256((__m256i *)(dst+32), _mm256_or_si256(mask, _mm256_shuffle_epi8(hi, expand)));
        }
    }
    return pico_pixel_tail(src, dst, n, channels, format) && _mm256_testc_si256(alpha,mask);
}
#endif

static inline bool pico_copy_pixels(const uint8_t *src, size_t pitch, unsigned channels,
                                    size_t width, size_t height, uint8_t *restrict dst,
                                    size_t stride, PicoPixelFormat format) {
    bool opaque = true;
#ifdef PICO_AVX2
    const bool avx2 = __builtin_cpu_supports("avx2");
#endif
    for (size_t y = 0; y < height; y++) {
        const uint8_t *s = src + y * pitch;
        uint8_t *d = dst + y * stride;
#if defined(__aarch64__) && defined(__ARM_NEON)
        if (channels >= 3) {
            opaque &= pico_neon_row(s, d, width, channels, format);
            continue;
        }
#elif defined(PICO_AVX2)
        if (channels >= 3 && avx2) {
            opaque &= pico_avx2_row(s, d, width, channels, format);
            continue;
        }
#endif
        opaque &= pico_pixel_tail(s, d, width, channels, format);
    }
    return opaque;
}
