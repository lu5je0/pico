// Decode only full groups from the standard base64 alphabet. The caller
// validates the size, trims padding, and handles the short final group.
#include <stddef.h>
#include <stdint.h>

// One bit per character class. The intersection of the high and low
// nibble masks accepts +/ (1), 0-9 (2), A-O/a-o (4) and P-Z/p-z (8).
static const uint8_t high[16] = {0,0,1,2,4,8,4,8,0,0,0,0,0,0,0,0};
static const uint8_t low[16] = {10,14,14,14,14,14,14,14,14,14,12,5,4,4,4,5};
// Subtract one from the high nibble of '/' to distinguish it from '+'.
static const int8_t shift[16] = {0,16,19,4,-65,-65,-71,-71,0,0,0,0,0,0,0,0};

#if defined(__x86_64__)
#include <immintrin.h>
__attribute__((target("avx2")))
static size_t decode_avx2(const uint8_t *src, uint8_t *dst, size_t len) {
    const __m256i hi_bits = _mm256_broadcastsi128_si256(_mm_loadu_si128((const __m128i *)high));
    const __m256i lo_bits = _mm256_broadcastsi128_si256(_mm_loadu_si128((const __m128i *)low));
    const __m256i offsets = _mm256_broadcastsi128_si256(_mm_loadu_si128((const __m128i *)shift));
    const __m256i order = _mm256_broadcastsi128_si256(
        _mm_setr_epi8(2,1,0,6,5,4,10,9,8,14,13,12,-1,-1,-1,-1));
    const __m256i mask = _mm256_set1_epi8(15);
    size_t i = 0;
    // Each lane stores 12 bytes plus 4 overwritten by the next lane or
    // the scalar tail. Leave at least 8 encoded bytes to cover the overlap.
    for (; i + 40 <= len; i += 32, dst += 24) {
        __m256i c = _mm256_loadu_si256((const __m256i *)(src + i));
        __m256i hi = _mm256_and_si256(_mm256_srli_epi16(c, 4), mask);
        __m256i ok = _mm256_and_si256(_mm256_shuffle_epi8(hi_bits, hi),
                                      _mm256_shuffle_epi8(lo_bits, _mm256_and_si256(c, mask)));
        if (_mm256_movemask_epi8(_mm256_cmpeq_epi8(ok, _mm256_setzero_si256()))) return SIZE_MAX;
        hi = _mm256_add_epi8(hi, _mm256_cmpeq_epi8(c, _mm256_set1_epi8('/')));
        __m256i v = _mm256_add_epi8(c, _mm256_shuffle_epi8(offsets, hi));
        __m256i pair = _mm256_maddubs_epi16(v, _mm256_set1_epi16(0x0140));
        __m256i block = _mm256_madd_epi16(pair, _mm256_set1_epi32(0x00011000));
        __m256i out = _mm256_shuffle_epi8(block, order);
        _mm_storeu_si128((__m128i *)dst, _mm256_castsi256_si128(out));
        _mm_storeu_si128((__m128i *)(dst+12), _mm256_extracti128_si256(out, 1));
    }
    return i;
}
#elif defined(__aarch64__)
#include <arm_neon.h>
static size_t decode_neon(const uint8_t *src, uint8_t *dst, size_t len) {
    size_t i = 0;
    for (; i + 64 <= len; i += 64, dst += 48) {
        uint8x16x4_t x = vld4q_u8(src + i);
        uint8x16_t invalid = vdupq_n_u8(0);
        for (int j = 0; j < 4; j++) {
            uint8x16_t c = x.val[j], hi = vshrq_n_u8(c, 4);
            uint8x16_t lo = vandq_u8(c, vdupq_n_u8(15));
            uint8x16_t ok = vandq_u8(vqtbl1q_u8(vld1q_u8(high), hi), vqtbl1q_u8(vld1q_u8(low), lo));
            invalid = vorrq_u8(invalid, vceqzq_u8(ok));
            hi = vaddq_u8(hi, vceqq_u8(c, vdupq_n_u8('/')));
            x.val[j] = vaddq_u8(c, vqtbl1q_u8(vld1q_u8((const uint8_t *)shift), hi));
        }
        if (vmaxvq_u8(invalid)) return SIZE_MAX;
        uint8x16x3_t out = {{
            vorrq_u8(vshlq_n_u8(x.val[0], 2), vshrq_n_u8(x.val[1], 4)),
            vorrq_u8(vshlq_n_u8(x.val[1], 4), vshrq_n_u8(x.val[2], 2)),
            vorrq_u8(vshlq_n_u8(x.val[2], 6), x.val[3]),
        }};
        vst3q_u8(dst, out);
    }
    return i;
}
#endif

size_t pico_kitty_base64(const uint8_t *src, uint8_t *dst, size_t len) {
#if defined(__x86_64__)
    if (__builtin_cpu_supports("avx2")) return decode_avx2(src, dst, len);
    return 0;
#elif defined(__aarch64__)
    return decode_neon(src, dst, len);
#else
    return 0;
#endif
}
