// Included by relay.c. libghostty owns the protocol, placement, scrolling and image data.
// The app only accepts inline Kitty data. File and shared-memory transports stay disabled.
#include <android/bitmap.h>
#include <time.h>

#define PICO_IMAGE_BUDGET (24*1024*1024)
#include "../../../../shared/kitty_image.h"
#define IMAGE_RECORD 17

static JavaVM *vm;
static jclass image_class;
static jmethodID decode_method;

static bool decode_png(void *unused, const GhosttyAllocator *alloc,
                       const uint8_t *bytes, size_t len, GhosttySysImage *out) {
    (void)unused;
    JNIEnv *env = NULL;
    if (!bytes || len < 24 || len > MAX_IMAGE_BYTES || memcmp(bytes, "\x89PNG\r\n\x1a\n", 8) ||
        (*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) return false;
    jbyteArray raw = (*env)->NewByteArray(env, (jsize)len);
    jobject bitmap = NULL;
    bool ok = false;
    if (!raw) goto done;
    (*env)->SetByteArrayRegion(env, raw, 0, (jsize)len, (const jbyte *)bytes);
    if ((*env)->ExceptionCheck(env)) goto done;
    bitmap = (*env)->CallStaticObjectMethod(env, image_class, decode_method, raw);
    if ((*env)->ExceptionCheck(env) || !bitmap) goto done;
    AndroidBitmapInfo info;
    void *pixels = NULL;
    if (AndroidBitmap_getInfo(env, bitmap, &info) != ANDROID_BITMAP_RESULT_SUCCESS ||
        info.format != ANDROID_BITMAP_FORMAT_RGBA_8888 ||
        !valid_image(info.width, info.height) ||
        AndroidBitmap_lockPixels(env, bitmap, &pixels) != ANDROID_BITMAP_RESULT_SUCCESS) goto done;
    const size_t width = (size_t)info.width * 4, size = width * info.height;
    uint8_t *dst = ghostty_alloc(alloc, size);
    if (dst) {
        for (size_t y = 0; y < info.height; y++)
            memcpy(dst + width * y, (uint8_t *)pixels + info.stride * y, width);
        *out = (GhosttySysImage){.width=info.width, .height=info.height, .data=dst, .data_len=size};
        ok = true;
    }
    AndroidBitmap_unlockPixels(env, bitmap);
done:
    if ((*env)->ExceptionCheck(env)) (*env)->ExceptionClear(env);
    if (bitmap) (*env)->DeleteLocalRef(env, bitmap);
    if (raw) (*env)->DeleteLocalRef(env, raw);
    return ok;
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *java_vm, void *reserved) {
    (void)reserved;
    vm = java_vm;
    JNIEnv *env = NULL;
    if ((*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) return JNI_ERR;
    jclass local = (*env)->FindClass(env, "io/pico/android/KittyGraphics");
    if (!local) return JNI_ERR;
    image_class = (*env)->NewGlobalRef(env, local);
    (*env)->DeleteLocalRef(env, local);
    if (!image_class) return JNI_ERR;
    decode_method = (*env)->GetStaticMethodID(env, image_class, "decodePng", "([B)Landroid/graphics/Bitmap;");
    if (!decode_method || ghostty_sys_set(GHOSTTY_SYS_OPT_DECODE_PNG, (const void *)decode_png) != GHOSTTY_SUCCESS)
        return JNI_ERR;
    return JNI_VERSION_1_6;
}

static bool report_device(GhosttyTerminal t, void *data, GhosttyDeviceAttributes *attrs) {
    (void)t;
    (void)data;
    attrs->primary.conformance_level = GHOSTTY_DA_CONFORMANCE_VT220;
    attrs->primary.features[0] = GHOSTTY_DA_FEATURE_ANSI_COLOR;
    attrs->primary.num_features = 1;
    attrs->secondary.device_type = GHOSTTY_DA_DEVICE_TYPE_VT220;
    return true;
}

static GhosttyKittyGraphics graphics_of(Vt *v) {
    GhosttyKittyGraphics g = NULL;
    ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &g);
    return g;
}

static jint step_animation(Vt *v) {
    GhosttyKittyGraphics g = graphics_of(v);
    if (!g) return 0;
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    uint64_t now = ts.tv_sec * 1000ULL + ts.tv_nsec / 1000000, next = 0;
    if (ghostty_kitty_graphics_animation_tick(g, now, &next) != GHOSTTY_SUCCESS) return 0;
    if (next <= now + 16) return 16;
    return next - now > 60000 ? 60000 : (jint)(next - now);
}

JNIEXPORT jintArray JNICALL Java_io_pico_android_KittyGraphics_placements(
        JNIEnv *env, jclass cls, jlong id) {
    (void)cls;
    Vt *v = acquire(id);
    if (!v) return NULL;
    GhosttyKittyGraphics g = graphics_of(v);
    GhosttyRenderStateImageIterator iter = NULL;
    jint *records = NULL;
    jintArray result = NULL;
    int count = 0, capacity = 0;
    if (!g || ghostty_render_state_image_iterator_new(NULL, &iter) != GHOSTTY_SUCCESS ||
        ghostty_render_state_get(v->render, GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR, &iter) != GHOSTTY_SUCCESS)
        goto done;
    unsigned remaining = MAX_PLACEMENTS;
    ImageInfo i;
    GhosttyImageLayer layer;
    while (pico_next_image(iter, &remaining, v->size, &i, &layer)) {
        uint32_t w, h;
        if (!pico_image_size(ghostty_kitty_graphics_image(g, i.id), &w, &h) ||
            !pico_image_fits(&i, w, h)) continue;
        uint32_t a[IMAGE_RECORD] = {
            i.id, (uint32_t)i.generation, (uint32_t)(i.generation >> 32), layer, i.z,
            i.x, i.y, i.width, i.height, i.sx, i.sy, i.sw, i.sh, w, h,
            v->size.cell_width, v->size.cell_height
        };
        if (count == capacity) {
            capacity = capacity ? capacity*2 : 8;
            jint *next = realloc(records, (size_t)capacity * sizeof(a));
            if (!next) break;
            records=next;
        }
        memcpy(records+count*IMAGE_RECORD,a,sizeof(a));
        ++count;
    }
    if (count) {
        result=(*env)->NewIntArray(env, count * IMAGE_RECORD);
        if (result) (*env)->SetIntArrayRegion(env,result,0,count * IMAGE_RECORD,records);
    }
done:
    if (iter) ghostty_render_state_image_iterator_free(iter);
    free(records);
    release(v);
    return result;
}

// Copy directly into a software bitmap. Android Canvas expects premultiplied RGBA.
JNIEXPORT jboolean JNICALL Java_io_pico_android_KittyGraphics_upload(
        JNIEnv *env, jclass cls, jlong id, jint image_id, jobject bitmap) {
    (void)cls;
    Vt *v=acquire(id);
    if (!v) return JNI_FALSE;
    jboolean ok=JNI_FALSE;
    GhosttyKittyGraphics g=graphics_of(v);
    PicoImagePixels pixels;
    AndroidBitmapInfo info;
    void *dst=NULL;
    if (!pico_read_image(g,(uint32_t)image_id,&pixels) ||
        AndroidBitmap_getInfo(env,bitmap,&info) != ANDROID_BITMAP_RESULT_SUCCESS ||
        info.format!=ANDROID_BITMAP_FORMAT_RGBA_8888 || pixels.width!=info.width ||
        pixels.height!=info.height || info.stride < pixels.width*4 ||
        AndroidBitmap_lockPixels(env,bitmap,&dst)!=ANDROID_BITMAP_RESULT_SUCCESS) goto done;
    pico_copy_pixels(pixels.data, (size_t)pixels.width*pixels.channels, pixels.channels,
                     pixels.width, pixels.height, dst, info.stride, PICO_PREMULTIPLIED_RGBA);
    AndroidBitmap_unlockPixels(env,bitmap);
    ok=JNI_TRUE;
done:
    release(v);
    return ok;
}
