// Only local JNI references from the current Vt.feed call cross this boundary.
typedef struct {
    JNIEnv *env;
    jobject view;
    uint8_t *read_buffer;
} AndroidClipboard;

static jmethodID clipboard_method(AndroidClipboard *c, const char *name, const char *signature) {
    JNIEnv *env = c->env;
    if ((*env)->ExceptionCheck(env)) return NULL;
    jclass cls = (*env)->GetObjectClass(env, c->view);
    if (!cls) return NULL;
    jmethodID method = (*env)->GetMethodID(env, cls, name, signature);
    (*env)->DeleteLocalRef(env, cls);
    return method;
}

static bool android_clip_read(void *context, const uint8_t **data, size_t *len) {
    AndroidClipboard *c = context;
    JNIEnv *env = c->env;
    jmethodID read = clipboard_method(c, "readClipboard", "()[B");
    if (!read) return false;
    jbyteArray text = (*env)->CallObjectMethod(env, c->view, read);
    if ((*env)->ExceptionCheck(env) || !text) return false;
    jsize n = (*env)->GetArrayLength(env, text);
    free(c->read_buffer);
    c->read_buffer = n <= PICO_CLIP_LIMIT ? malloc((size_t)n + 1) : NULL;
    if (c->read_buffer) {
        (*env)->GetByteArrayRegion(env, text, 0, n, (jbyte *)c->read_buffer);
        *data = c->read_buffer;
        *len = (size_t)n;
    }
    (*env)->DeleteLocalRef(env, text);
    return c->read_buffer && !(*env)->ExceptionCheck(env);
}

static bool android_clip_write(void *context, const uint8_t *data, size_t len) {
    AndroidClipboard *c = context;
    JNIEnv *env = c->env;
    jmethodID write = clipboard_method(c, "writeClipboard", "([B)Z");
    if (!write) return false;
    jbyteArray text = (*env)->NewByteArray(env, (jsize)len);
    if (!text) return false;
    if (len) (*env)->SetByteArrayRegion(env, text, 0, (jsize)len, (const jbyte *)data);
    bool ok = !(*env)->ExceptionCheck(env) && (*env)->CallBooleanMethod(env, c->view, write, text);
    (*env)->DeleteLocalRef(env, text);
    return ok && !(*env)->ExceptionCheck(env);
}
