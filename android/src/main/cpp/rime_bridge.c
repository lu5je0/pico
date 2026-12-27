/*
 * JNI adapter for the public librime C API. All calls run on RimeEngine's
 * single worker. Each terminal owns a separate session and composition.
 * Only reload the modules after all sessions have been destroyed.
 */
#include <dlfcn.h>
#include <jni.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <rime_api.h>

#define JNI(name) Java_dev_relay_ssh_RimeEngine_##name
enum { MAX_CANDIDATES = 40, FIELDS = 4 };

static RimeApi* api;
static char shared[PATH_MAX], user[PATH_MAX], schema[128];

static int copy_argument(JNIEnv* env, jstring value, char* dest, size_t capacity) {
    if (!value) return 0;
    const char* data = (*env)->GetStringUTFChars(env, value, NULL);
    if (!data) return 0;
    // Private Android application directories and the packaged schema ID are ASCII.
    size_t n = strlen(data);
    int valid = n && n < capacity;
    if (valid) memcpy(dest, data, n + 1);
    (*env)->ReleaseStringUTFChars(env, value, data);
    return valid;
}

static int is_directory(const char* path) {
    struct stat info;
    return stat(path, &info) == 0 && S_ISDIR(info.st_mode);
}

static void initialize_engine(RimeApi* engine, int first) {
    RIME_STRUCT(RimeTraits, traits);
    traits.shared_data_dir = shared;
    traits.user_data_dir = user;
    traits.distribution_name = "Relay SSH";
    traits.distribution_code_name = "relay";
    traits.app_name = "rime.relay";
    traits.log_dir = "";
    traits.min_log_level = 3;
    // The shipped build/ already contains the schema, prism and compiled tables.
    // Running maintenance here would recompile the dictionary on the phone.
    if (first) engine->setup(&traits);
    engine->initialize(&traits);
}

JNIEXPORT jstring JNICALL JNI(initNative)(JNIEnv* env, jclass type,
        jstring shared_dir, jstring user_dir, jstring schema_id) {
    (void)type;
    if (api) return NULL;
    if (!copy_argument(env, shared_dir, shared, sizeof(shared)) ||
        !copy_argument(env, user_dir, user, sizeof(user)) ||
        !copy_argument(env, schema_id, schema, sizeof(schema))) {
        if ((*env)->ExceptionCheck(env)) return NULL;
        return (*env)->NewStringUTF(env, "Invalid Rime directory or schema ID");
    }
    if (!is_directory(shared) || !is_directory(user))
        return (*env)->NewStringUTF(env, "Missing Rime data directory");

    // Load the C ABI only. A packaged engine may also include another host's
    // JNI_OnLoad, which must not be registered with this application.
    void* handle = dlopen("librime.so", RTLD_NOW | RTLD_LOCAL);
    if (!handle) return (*env)->NewStringUTF(env, "Cannot load librime.so");
    RimeApi* (*get_api)(void) = (RimeApi* (*)(void))dlsym(handle, "rime_get_api");
    RimeApi* engine = get_api ? get_api() : NULL;
    if (!RIME_PROVIDED(engine, get_input) ||
        !RIME_PROVIDED(engine, select_candidate) ||
        !RIME_PROVIDED(engine, candidate_list_begin) ||
        !RIME_PROVIDED(engine, candidate_list_next) ||
        !RIME_PROVIDED(engine, candidate_list_end)) {
        dlclose(handle);
        return (*env)->NewStringUTF(env, "Unsupported librime C API");
    }
    initialize_engine(engine, 1);
    api = engine;
    return NULL;
}

JNIEXPORT void JNICALL JNI(reloadNative)(JNIEnv* env, jclass type) {
    (void)env;
    (void)type;
    if (!api) return;
    // Octagram caches the mapped file by language across input sessions.
    api->finalize();
    initialize_engine(api, 0);
}

JNIEXPORT jboolean JNICALL JNI(modelLoadedNative)(JNIEnv* env, jclass type) {
    (void)env;
    (void)type;
    if (!api) return JNI_FALSE;
    FILE* maps = fopen("/proc/self/maps", "r");
    if (!maps) return JNI_FALSE;
    char line[PATH_MAX + 256];
    jboolean loaded = JNI_FALSE;
    while (fgets(line, sizeof line, maps)) {
        // Ignore stale mappings marked "(deleted)" after an atomic upgrade.
        const char* name = strrchr(line, '/');
        if (!name || strcmp(name + 1, "wanxiang-lts-zh-hans.gram\n")) continue;
        unsigned long long start, end, offset, inode;
        char perms[5];
        if (sscanf(line, "%llx-%llx %4s %llx %*s %llu",
                   &start, &end, perms, &offset, &inode) == 5 &&
            end > start && !offset && inode && perms[0] == 'r' && perms[1] == '-') {
            loaded = JNI_TRUE;
            break;
        }
    }
    fclose(maps);
    return loaded;
}

JNIEXPORT jlong JNICALL JNI(openNative)(JNIEnv* env, jclass type) {
    (void)env;
    (void)type;
    if (!api) return 0;
    RimeSessionId id = api->create_session();
    if (!id) return 0;
    char selected[sizeof(schema)] = {0};
    if (!api->get_current_schema(id, selected, sizeof(selected)) || strcmp(selected, schema)) {
        if (!api->select_schema(id, schema) ||
            !api->get_current_schema(id, selected, sizeof(selected)) || strcmp(selected, schema)) {
            api->destroy_session(id);
            return 0;
        }
    }
    api->set_option(id, "ascii_mode", False);
    api->set_option(id, "full_shape", False);
    api->set_option(id, "ascii_punct", False);
    api->set_option(id, "s2t", False);
    api->set_option(id, "s2hk", False);
    api->set_option(id, "s2tw", False);
    api->set_option(id, "s2s", True);
    return (jlong)id;
}

JNIEXPORT void JNICALL JNI(closeNative)(JNIEnv* env, jclass type, jlong session) {
    (void)env;
    (void)type;
    if (api && session) api->destroy_session((RimeSessionId)session);
}

static jstring text(JNIEnv* env, jclass string, const char* value) {
    if (!value) value = "";
    // For BMP-only NUL-terminated text, UTF-8 and JNI's modified UTF-8 agree.
    // Use Android's standard UTF-8 decoder for supplementary Han and emoji.
    const unsigned char* p = (const unsigned char*)value;
    while (*p && *p < 0xf0) ++p;
    if (!*p) return (*env)->NewStringUTF(env, value);
    size_t n = strlen(value);
    if (n > INT_MAX) return NULL;
    jmethodID ctor = (*env)->GetMethodID(env, string, "<init>", "([BLjava/lang/String;)V");
    if (!ctor) return NULL;
    jbyteArray bytes = (*env)->NewByteArray(env, (jsize)n);
    if (!bytes) return NULL;
    (*env)->SetByteArrayRegion(env, bytes, 0, (jsize)n, (const jbyte*)value);
    if ((*env)->ExceptionCheck(env)) return NULL;
    jstring charset = (*env)->NewStringUTF(env, "UTF-8");
    if (!charset) return NULL;
    jstring result = (jstring)(*env)->NewObject(env, string, ctor, bytes, charset);
    (*env)->DeleteLocalRef(env, charset);
    (*env)->DeleteLocalRef(env, bytes);
    return result;
}

JNIEXPORT jobjectArray JNICALL JNI(inputNative)(JNIEnv* env, jclass type,
        jlong session, jint key, jint index) {
    (void)type;
    RimeSessionId id = (RimeSessionId)session;
    if (!api || !id || !api->find_session(id)) return NULL;
    if ((*env)->EnsureLocalCapacity(env, MAX_CANDIDATES + FIELDS + 8) != JNI_OK) return NULL;
    jclass string = (*env)->FindClass(env, "java/lang/String");
    if (!string) return NULL;

    Bool handled = False;
    if (key == -2) {
        api->clear_composition(id);
        handled = True;
    } else if (key == -1 && index >= 0 && index < MAX_CANDIDATES) {
        handled = api->select_candidate(id, (size_t)index);
    } else if (key > 0) {
        handled = api->process_key(id, key, 0);
    }

    jstring fields[FIELDS + MAX_CANDIDATES];
    RIME_STRUCT(RimeCommit, commit);
    Bool committed = api->get_commit(id, &commit);
    fields[0] = text(env, string, committed ? commit.text : "");
    if (committed) api->free_commit(&commit);
    if (!fields[0]) return NULL;

    RIME_STRUCT(RimeContext, context);
    if (!api->get_context(id, &context)) return NULL;
    fields[1] = text(env, string, context.composition.preedit);
    api->free_context(&context);
    if (!fields[1]) return NULL;
    fields[2] = text(env, string, api->get_input(id));
    if (!fields[2]) return NULL;
    fields[3] = (*env)->NewStringUTF(env, handled ? "1" : "0");
    if (!fields[3]) return NULL;

    int count = FIELDS;
    RimeCandidateListIterator it = {0};
    if (api->candidate_list_begin(id, &it)) {
        while (count < FIELDS + MAX_CANDIDATES && api->candidate_list_next(&it)) {
            fields[count] = text(env, string, it.candidate.text);
            if (!fields[count]) {
                api->candidate_list_end(&it);
                return NULL;
            }
            ++count;
        }
        api->candidate_list_end(&it);
    }

    jobjectArray result = (*env)->NewObjectArray(env, count, string, NULL);
    if (!result) return NULL;
    for (int i = 0; i < count; ++i) {
        (*env)->SetObjectArrayElement(env, result, i, fields[i]);
        if ((*env)->ExceptionCheck(env)) return NULL;
    }
    return result;
}
