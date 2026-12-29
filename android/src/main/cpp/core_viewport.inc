// The Java reader owns its incomplete prefix. No allocation or native handle
// survives a call, and no VM calls are made while input is pinned.
extern int32_t pico_viewport_next(const uint8_t *input, size_t len,
                                  const uint8_t *pending, size_t used,
                                  uint16_t max_rows, int32_t result[4]);
extern float pico_viewport_fit(int32_t width, int32_t height,
                               int32_t virtual_width, int32_t virtual_height);

JNIEXPORT jfloat JNICALL
Java_io_pico_android_RelayViewport_fit(JNIEnv *env, jclass cls, jint w, jint h, jint vw, jint vh) {
    (void)env;
    (void)cls;
    return pico_viewport_fit(w, h, vw, vh);
}

JNIEXPORT jint JNICALL
Java_io_pico_android_RelayViewport_next(JNIEnv *env, jclass cls, jbyteArray input, jint pos,
                                     jbyteArray prefix, jint used, jint max_rows, jintArray result) {
    (void)cls;
    if (!input || !prefix || !result || pos < 0 || used < 0 || max_rows <= 0 || max_rows > 512) return -3;
    jsize size = (*env)->GetArrayLength(env, input);
    if (pos >= size) return -3;

    jbyte saved[32];
    if (used) {
        if ((size_t)used > sizeof(saved) || used > (*env)->GetArrayLength(env, prefix)) return -3;
        (*env)->GetByteArrayRegion(env, prefix, 0, used, saved);
        if ((*env)->ExceptionCheck(env)) return -3;
    }
    int32_t fields[4];
    void *base = (*env)->GetPrimitiveArrayCritical(env, input, NULL);
    if (!base) return -3;
    int32_t status = pico_viewport_next((const uint8_t *)base + pos, (size_t)(size - pos),
                                         (const uint8_t *)saved, (size_t)used,
                                         (uint16_t)max_rows, fields);
    (*env)->ReleasePrimitiveArrayCritical(env, input, base, JNI_ABORT);
    if (status == -2) {
        jint info[4] = {fields[0], fields[1], fields[2], fields[3]};
        (*env)->SetIntArrayRegion(env, result, 0, 4, info);
    }
    return status;
}

extern uint32_t pico_group_size(int32_t flags, int32_t width, int32_t height);
JNIEXPORT jint JNICALL
Java_io_pico_android_RelayViewport_groupSize(JNIEnv *env, jclass cls, jint flags, jint width, jint height) {
    (void)env;
    (void)cls;
    return (jint)pico_group_size(flags,width,height);
}
