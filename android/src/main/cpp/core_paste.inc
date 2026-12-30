// A single reusable buffer for all blocks. Never pin the source while doing IO.
typedef int32_t (*PasteCallback)(void *,int32_t,size_t,uint8_t *,size_t,uint64_t,int64_t,uint64_t);
extern void pico_paste(const uint8_t *,size_t,uint8_t,void *,PasteCallback);
typedef struct {
    JNIEnv *env;
    jobject self;
    jmethodID callback;
    jbyteArray buffer;
} PasteHost;

static int32_t paste_callback(void *ctx,int32_t op,size_t index,uint8_t *data,size_t len,
                              uint64_t done,int64_t total,uint64_t speed) {
    PasteHost *h=ctx;
    JNIEnv *e=h->env;
    if ((*e)->ExceptionCheck(e) || len>32768) return -1;
    if (op==3 || op==7 || op==8)
        (*e)->SetByteArrayRegion(e,h->buffer,0,(jsize)len,(const jbyte *)data);
    if ((*e)->ExceptionCheck(e)) return -1;
    jint n=(*e)->CallIntMethod(e,h->self,h->callback,(jint)op,(jint)index,h->buffer,(jint)len,
                               (jlong)done,(jlong)total,(jlong)speed);
    if ((*e)->ExceptionCheck(e)) return -1;
    if ((op==1 || op==2) && n>0 && (size_t)n<=len)
        (*e)->GetByteArrayRegion(e,h->buffer,0,n,(jbyte *)data);
    return (*e)->ExceptionCheck(e)?-1:n;
}
JNIEXPORT void JNICALL Java_io_pico_android_PasteStream_transfer(JNIEnv *e,jobject self,jbyteArray meta,jboolean local) {
    jsize n=(*e)->GetArrayLength(e,meta);
    jclass cls=(*e)->GetObjectClass(e,self);
    if (!cls) return;
    jmethodID method=(*e)->GetMethodID(e,cls,"onBlock","(II[BIJJJ)I");
    if (!method) return;
    PasteHost host={e,self,method,(*e)->NewByteArray(e,32768)};
    if (!host.buffer) return;
    jbyte *p=(*e)->GetByteArrayElements(e,meta,NULL);
    if (!p) return;
    pico_paste((uint8_t *)p,(size_t)n,local,&host,paste_callback);
    (*e)->ReleaseByteArrayElements(e,meta,p,JNI_ABORT);
}
