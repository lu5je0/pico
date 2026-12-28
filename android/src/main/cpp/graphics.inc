// Included by relay.c. libghostty owns the protocol, placement, scrolling and image data.
// The app only accepts inline Kitty data. File and shared-memory transports stay disabled.
#include <android/bitmap.h>
#include <time.h>

#define MAX_GRAPHIC_BYTES (24u * 1024u * 1024u)
#define MAX_PLACEMENTS 2048
#define IMAGE_RECORD 19

static JavaVM *vm;
static jclass image_class;
static jmethodID decode_method;

static bool decode_png(void *unused, const GhosttyAllocator *alloc,
                       const uint8_t *bytes, size_t len, GhosttySysImage *out) {
    (void)unused;
    JNIEnv *env = NULL;
    if (!bytes || len < 24 || len > MAX_GRAPHIC_BYTES || memcmp(bytes, "\x89PNG\r\n\x1a\n", 8) ||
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
        !info.width || !info.height || info.width > 8192 || info.height > 8192 ||
        (uint64_t)info.width * info.height * 4 > MAX_GRAPHIC_BYTES ||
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

#define IDATA(k) GHOSTTY_RENDER_STATE_IMAGE_DATA_##k
#define GDATA(k) GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_##k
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
    const GhosttyRenderStateImageData fields[] = {
        IDATA(IMAGE_ID),IDATA(IMAGE_GENERATION),IDATA(LAYER),IDATA(Z),IDATA(VIEWPORT_COL),IDATA(VIEWPORT_ROW),
        IDATA(CELL_OFFSET_X),IDATA(CELL_OFFSET_Y),IDATA(PIXEL_WIDTH),IDATA(PIXEL_HEIGHT),
        IDATA(SOURCE_X),IDATA(SOURCE_Y),IDATA(SOURCE_WIDTH),IDATA(SOURCE_HEIGHT)
    };
    while (count < MAX_PLACEMENTS && ghostty_render_state_image_iterator_next(iter)) {
        uint64_t generation = 0;
        uint32_t a[IMAGE_RECORD] = {0};
        void *values[] = {a,&generation,a+3,a+4,a+5,a+6,a+7,a+8,a+9,a+10,a+11,a+12,a+13,a+14};
        if (ghostty_render_state_image_get_multi(iter, sizeof(fields)/sizeof(fields[0]),
                fields, values, NULL) != GHOSTTY_SUCCESS) continue;
        GhosttyKittyGraphicsImage img = ghostty_kitty_graphics_image(g, a[0]);
        if (!img || ghostty_kitty_graphics_image_get(img,GDATA(WIDTH),a+15) != GHOSTTY_SUCCESS ||
            ghostty_kitty_graphics_image_get(img,GDATA(HEIGHT),a+16) != GHOSTTY_SUCCESS) continue;
        if (!a[9] || !a[10] || !a[13] || !a[14] || !a[15] || !a[16] ||
            a[15]>8192 || a[16]>8192 || a[15]*a[16]*4u>MAX_GRAPHIC_BYTES ||
            (uint64_t)a[11]+a[13]>a[15] || (uint64_t)a[12]+a[14]>a[16]) continue;
        a[1]=(uint32_t)generation; a[2]=(uint32_t)(generation>>32);
        a[17]=v->size.cell_width; a[18]=v->size.cell_height;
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
    GhosttyKittyGraphicsImage img=g?ghostty_kitty_graphics_image(g,(uint32_t)image_id):NULL;
    GhosttyString pixels={0};
    GhosttyKittyImageFormat format;
    uint32_t width,height;
    AndroidBitmapInfo info;
    void *dst=NULL;
    if (!img || ghostty_kitty_graphics_image_get(img,GDATA(WIDTH),&width) != GHOSTTY_SUCCESS ||
        ghostty_kitty_graphics_image_get(img,GDATA(HEIGHT),&height) != GHOSTTY_SUCCESS ||
        ghostty_kitty_graphics_image_get(img,GDATA(FORMAT),&format) != GHOSTTY_SUCCESS ||
        ghostty_kitty_graphics_image_get(img,GDATA(PIXELS),&pixels) != GHOSTTY_SUCCESS ||
        AndroidBitmap_getInfo(env,bitmap,&info) != ANDROID_BITMAP_RESULT_SUCCESS ||
        info.format!=ANDROID_BITMAP_FORMAT_RGBA_8888 || width!=info.width || height!=info.height) goto done;
    unsigned channels = format==GHOSTTY_KITTY_IMAGE_FORMAT_RGBA?4:format==GHOSTTY_KITTY_IMAGE_FORMAT_RGB?3:
        format==GHOSTTY_KITTY_IMAGE_FORMAT_GRAY_ALPHA?2:format==GHOSTTY_KITTY_IMAGE_FORMAT_GRAY?1:0;
    if (!channels || !pixels.ptr || (uint64_t)width*height*channels!=pixels.len ||
        AndroidBitmap_lockPixels(env,bitmap,&dst)!=ANDROID_BITMAP_RESULT_SUCCESS) goto done;
    const uint8_t *src=pixels.ptr;
    for (uint32_t y=0;y<height;y++) {
        uint8_t *d=(uint8_t*)dst+(size_t)y*info.stride;
        for (uint32_t x=0;x<width;x++,d+=4,src+=channels) {
            unsigned alpha=(channels==2 || channels==4)?src[channels-1]:255;
            if (alpha==255 && channels==4) { memcpy(d,src,4); continue; }
            d[0]=(src[0]*alpha+127)/255;
            d[1]=(src[channels>=3?1:0]*alpha+127)/255;
            d[2]=(src[channels>=3?2:0]*alpha+127)/255;
            d[3]=(uint8_t)alpha;
        }
    }
    AndroidBitmap_unlockPixels(env,bitmap);
    ok=JNI_TRUE;
done:
    release(v);
    return ok;
}
