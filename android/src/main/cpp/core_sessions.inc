// Remote metadata may only cross into Java after validation by pico-core.
// All valid wire fields are ASCII, a subset of both UTF-8 and JNI modified UTF-8.
extern char *pico_sessions_parse(const char *json);
extern void pico_sessions_free(char *json);
extern bool pico_sessions_matches_target(const char *row, bool via, const char *host,
                                        const char *user, int32_t port);
extern bool pico_sessions_same_jump(const char *selected, const char *fresh);

JNIEXPORT jstring JNICALL
Java_io_pico_android_RelaySessions_parseListing(JNIEnv *env, jclass cls, jstring json) {
    (void)cls;
    if (!json || (*env)->GetStringLength(env, json) > 65536) return NULL;
    const char *in = (*env)->GetStringUTFChars(env, json, NULL);
    if (!in) return NULL;
    char *rows = pico_sessions_parse(in);
    (*env)->ReleaseStringUTFChars(env, json, in);
    if (!rows) return NULL;
    jstring result = (*env)->NewStringUTF(env, rows);
    pico_sessions_free(rows);
    return result;
}

extern char *pico_sessions_plan(const char *json);
JNIEXPORT jstring JNICALL
Java_io_pico_android_RelaySessions_splitPlan(JNIEnv *env, jclass cls, jstring json) {
    (void)cls;
    if (!json || (*env)->GetStringLength(env, json) > 65536) return NULL;
    const char *in = (*env)->GetStringUTFChars(env, json, NULL);
    if (!in) return NULL;
    char *rows = pico_sessions_plan(in);
    (*env)->ReleaseStringUTFChars(env, json, in);
    if (!rows) return NULL;
    jstring result = (*env)->NewStringUTF(env, rows);
    pico_sessions_free(rows);
    return result;
}

JNIEXPORT jboolean JNICALL
Java_io_pico_android_RelaySessions_matchesTarget(JNIEnv *env, jclass cls, jstring row,
                                              jboolean via, jstring host, jstring user, jint port) {
    (void)cls;
    if (!row || !host || !user) return JNI_FALSE;
    const char *r = (*env)->GetStringUTFChars(env, row, NULL);
    const char *h = r ? (*env)->GetStringUTFChars(env, host, NULL) : NULL;
    const char *u = h ? (*env)->GetStringUTFChars(env, user, NULL) : NULL;
    bool ok = u && pico_sessions_matches_target(r, via != JNI_FALSE, h, u, port);
    if (u) (*env)->ReleaseStringUTFChars(env, user, u);
    if (h) (*env)->ReleaseStringUTFChars(env, host, h);
    if (r) (*env)->ReleaseStringUTFChars(env, row, r);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL
Java_io_pico_android_RelaySessions_sameJump(JNIEnv *env, jclass cls, jstring selected, jstring fresh) {
    (void)cls;
    if (!selected || !fresh) return JNI_FALSE;
    const char *a = (*env)->GetStringUTFChars(env, selected, NULL);
    const char *b = a ? (*env)->GetStringUTFChars(env, fresh, NULL) : NULL;
    bool ok = b && pico_sessions_same_jump(a, b);
    if (b) (*env)->ReleaseStringUTFChars(env, fresh, b);
    if (a) (*env)->ReleaseStringUTFChars(env, selected, a);
    return ok ? JNI_TRUE : JNI_FALSE;
}
