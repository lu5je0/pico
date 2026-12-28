// One Rust protocol per transfer. The session lock is held through every
// dispatch. The file picker runs in Java after the native call has returned.
typedef int32_t (*PicoTrzCallback)(void *, int32_t, const uint8_t *, uint8_t *,
                                   size_t, uint64_t, uint64_t);
extern size_t pico_trzsz_marker(const uint8_t *, size_t, uint8_t *, size_t);
extern void *pico_trzsz_new(uint8_t, bool);
extern void pico_trzsz_free(void *);
extern int32_t pico_trzsz_step(void *, int32_t, const uint8_t *, size_t,
                               uint64_t, void *, PicoTrzCallback);

typedef struct {
    JNIEnv *env;
    jobject session;
    jmethodID on_event;
} PicoTrzHost;

static int32_t pico_trz_event(void *ctx, int32_t code, const uint8_t *in, uint8_t *out,
                              size_t length, uint64_t done, uint64_t total) {
    PicoTrzHost *host = ctx;
    JNIEnv *env = host->env;
    if ((*env)->ExceptionCheck(env) || length > INT32_MAX) return -1;
    if (!host->on_event) {
        jclass cls = (*env)->GetObjectClass(env, host->session);
        if (!cls) return -1;
        host->on_event = (*env)->GetMethodID(env, cls, "onEvent", "(I[BJJ)I");
        (*env)->DeleteLocalRef(env, cls);
        if (!host->on_event) return -1;
    }
    jbyteArray bytes = NULL;
    if (length) {
        bytes = (*env)->NewByteArray(env, (jsize)length);
        if (!bytes) return -1;
        if (in) (*env)->SetByteArrayRegion(env, bytes, 0, (jsize)length, (const jbyte *)in);
    }
    jint result = -1;
    if (!(*env)->ExceptionCheck(env)) {
        result = (*env)->CallIntMethod(env, host->session, host->on_event,
                                       (jint)code, bytes, (jlong)done, (jlong)total);
        if (!(*env)->ExceptionCheck(env) && out && result > 0 && (size_t)result <= length)
            (*env)->GetByteArrayRegion(env, bytes, 0, result, (jbyte *)out);
    }
    if (bytes) (*env)->DeleteLocalRef(env, bytes);
    return (*env)->ExceptionCheck(env) ? -1 : result;
}

JNIEXPORT jbyteArray JNICALL
Java_io_pico_android_Trzsz_nativeMarker(JNIEnv *env, jclass cls, jbyteArray bytes, jint length) {
    (void)cls;
    uint8_t input[128], output[128];
    if (!bytes || length <= 0 || (size_t)length >= sizeof(input) ||
        length > (*env)->GetArrayLength(env, bytes)) return NULL;
    (*env)->GetByteArrayRegion(env, bytes, 0, length, (jbyte *)input);
    if ((*env)->ExceptionCheck(env)) return NULL;
    size_t n = pico_trzsz_marker(input, (size_t)length, output, sizeof(output));
    if (n < 2 || n > sizeof(output)) return NULL;
    jbyteArray result = (*env)->NewByteArray(env, (jsize)n);
    if (result) (*env)->SetByteArrayRegion(env, result, 0, (jsize)n, (const jbyte *)output);
    return result;
}

JNIEXPORT jlong JNICALL
Java_io_pico_android_Trzsz_nativeOpen(JNIEnv *env, jclass cls, jbyte mode, jboolean windows) {
    (void)env; (void)cls;
    return (jlong)(uintptr_t)pico_trzsz_new((uint8_t)mode, windows == JNI_TRUE);
}

JNIEXPORT void JNICALL
Java_io_pico_android_Trzsz_nativeClose(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    pico_trzsz_free((void *)(uintptr_t)handle);
}

JNIEXPORT jint JNICALL
Java_io_pico_android_Trzsz_nativeStep(JNIEnv *env, jclass cls, jobject session, jlong handle,
                                    jint action, jbyteArray bytes, jint offset, jint count, jlong total) {
    (void)cls;
    jsize len = bytes ? (*env)->GetArrayLength(env, bytes) : 0;
    if (!handle || !session || offset < 0 || count < 0 || offset > len || count > len - offset ||
        total < 0) return -1;
    // Do not use GetPrimitiveArrayCritical here. SAF streams can block during
    // a callback and the VM must be free to allocate memory and run the GC.
    jbyte *input = count ? (*env)->GetByteArrayElements(env, bytes, NULL) : NULL;
    if (count && !input) return -1;
    PicoTrzHost host = {env, session, NULL};
    jint status = pico_trzsz_step((void *)(uintptr_t)handle, action,
        input ? (const uint8_t *)input + offset : NULL, (size_t)count, (uint64_t)total,
        &host, pico_trz_event);
    if (input) (*env)->ReleaseByteArrayElements(env, bytes, input, JNI_ABORT);
    return status;
}
