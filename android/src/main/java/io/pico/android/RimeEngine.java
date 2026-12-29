package io.pico.android;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import java.io.*;
import java.util.Arrays;
import java.util.HashSet;
import java.util.function.Consumer;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/** One composition per SSH tab. No composing text goes to the PTY. */
final class RimeEngine {
    private static final ExecutorService WORKER = Executors.newSingleThreadExecutor(r -> {
        Thread thread = new Thread(r, "wanxiang");
        thread.setDaemon(true);
        return thread;
    });
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final String DATA = "wanxiang-2132f8b71e29";
    private static boolean initialized;
    private static final HashSet<RimeEngine> sessions=new HashSet<>(); // WORKER only
    private static boolean pendingReload;
    private static volatile boolean modelLoaded;
    private static native String initNative(String sharedDir, String userDir, String schema);
    private static native void reloadNative();
    private static native boolean modelLoadedNative();
    private static native long openNative();
    private static native void closeNative(long session);
    private static native String[] inputNative(long session, int key, int index);

    interface Events {
        void changed();
        void commit(String value);
        void direct(String key, boolean ctrl, boolean alt, boolean shift);
        void unavailable();
    }

    private static void mkdir(File dir) throws IOException {
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("Rime data directory");
    }
    static File profile(Context ctx){return new File(ctx.getNoBackupFilesDir(),"rime/profile");}
    static boolean modelLoaded(){return modelLoaded;}
    static void modelInstalled(Context ctx,Consumer<String> done){
        WORKER.execute(()->{
            String message;
            try{
                pendingReload=initialized;
                initialize(ctx);
                if(!reloadIfIdle())message="模型已安装，完成当前拼音后启用";
                else{
                    long probe=openNative();
                    modelLoaded=probe!=0&&modelLoadedNative();
                    if(probe!=0)closeNative(probe);
                    message=modelLoaded?"模型已启用":"模型未能加载，请重新下载";
                }
            }catch(IOException|RuntimeException|LinkageError e){
                message="模型已保存，重新打开应用后重试";
            }
            String result=message;
            MAIN.post(()->done.accept(result));
        });
    }
    // Octagram caches its mapping for the process. Never destroy a tab's
    // in-progress composition, and never reload with outstanding native IDs.
    private static boolean reloadIfIdle(){
        if(!pendingReload)return true;
        for(RimeEngine engine:sessions)if(engine.last!=null&&engine.active())return false;
        for(RimeEngine engine:sessions){
            closeNative(engine.session);
            engine.session=0;
            engine.last=null;
        }
        sessions.clear();
        reloadNative();
        modelLoaded=false;
        pendingReload=false;
        return true;
    }
    private static void initialize(Context context) throws IOException {
        if (initialized) return;
        System.loadLibrary("picoime");
        File root = new File(context.getNoBackupFilesDir(), "rime");
        File user = profile(context);
        File directory = new File(root, DATA);
        mkdir(user);
        if (!directory.isDirectory()) {
            File tmp = new File(root, DATA + ".tmp");
            mkdir(new File(tmp, "build"));
            try (ZipInputStream zip = new ZipInputStream(new BufferedInputStream(
                    context.getAssets().open("rime/wanxiang.zip"), 65536))) {
                byte[] buffer = new byte[65536];
                long total = 0;
                for (ZipEntry e; (e = zip.getNextEntry()) != null;) {
                    if (e.isDirectory()) continue;
                    if (!e.getName().matches("build/[a-zA-Z0-9_.-]+[.](bin|yaml)"))
                        throw new IOException("Invalid dictionary path");
                    try (OutputStream out = new BufferedOutputStream(
                            new FileOutputStream(new File(tmp,e.getName())), 65536)) {
                        for (int n; (n=zip.read(buffer)) != -1;) {
                            total += n;
                            if (total > 120L*1024*1024) throw new IOException("Dictionary size");
                            out.write(buffer, 0, n);
                        }
                    }
                }
            }
            if (!new File(tmp, "build/wanxiang.table.bin").isFile() || !tmp.renameTo(directory))
                throw new IOException("Incomplete dictionary");
        }
        String error = initNative(directory.getPath(), user.getPath(), "wanxiang");
        if (error != null) throw new IOException(error);
        initialized = true;
        // Only remove superseded application dictionaries, never the user profile.
        File[] old=root.listFiles(f->!f.equals(directory)&&f.getName().matches("wanxiang-[0-9a-f]{12}"));
        if(old!=null)for(File dir:old){
            File build=new File(dir,"build");
            File[] files=build.listFiles();
            if(files!=null)for(File file:files)file.delete();
            build.delete();
            dir.delete();
        }
    }

    private final Context context;
    private final Events events;
    private volatile int epoch;
    private long session;   // native state belongs only to WORKER
    private String[] last;
    private String preedit = "", rawKeys = "";
    private String[] words = new String[0];

    RimeEngine(Context context, Events events) {
        this.context = context.getApplicationContext();
        this.events = events;
    }
    String rawKeys() { return rawKeys; }
    String preedit() { return preedit; }
    boolean composing() { return !preedit.isEmpty(); }
    String[] candidates() { return words; }

    void start() {
        submit(null, false, false, false, -1, null);
    }

    void stop() {
        epoch++;
        preedit = rawKeys = "";
        words = new String[0];
        WORKER.execute(() -> {
            if (session != 0) closeNative(session);
            sessions.remove(this);
            session = 0;
            last = null;
            reloadIfIdle();
        });
    }
    void choose(int index, String word) { submit(null,false,false,false,index,word); }
    void key(String name,boolean ctrl,boolean alt,boolean shift) { submit(name,ctrl,alt,shift,-1,null); }

    private String[] step(int key, int index) throws IOException {
        String[] state=inputNative(session,key,index);
        if (state == null || state.length < 4) throw new IOException("Rime session");
        return last=state;
    }
    private boolean active() { return !last[2].isEmpty() || !last[1].isEmpty(); }

    private void submit(String key, boolean ctrl, boolean alt, boolean shift, int index, String candidate) {
        final int ticket=epoch;
        WORKER.execute(() -> {
            if (ticket != epoch) return;
            try {
                initialize(context);
                if (session == 0) {
                    session=openNative();
                    if (session == 0) throw new IOException("Rime schema");
                    sessions.add(this);
                    if(!modelLoaded&&GrammarModel.file(context).isFile())modelLoaded=modelLoadedNative();
                    step(0,0);
                }
                String committed="";
                boolean direct=false;
                if (index >= 0) {
                    if (last.length<=index+4 || !last[index+4].equals(candidate)) return;
                    committed=step(-1,index)[0];
                } else if (key!=null) {
                    boolean pending=active();
                    if (ctrl||alt||shift||key.equals("Ctrl+B")) {
                        if (pending) step(-2,0);
                        direct=true;
                    } else if (key.equals("Enter")) {
                        if (!pending) direct=true;
                        else {
                            // Commit raw keys without preedit spacing or a shell newline.
                            committed=last[2];
                            step(-2,0);
                        }
                    } else if (key.equals("Space")) {
                        if (!pending) direct=true;
                        else if (last.length>4) committed=step(-1,0)[0];
                    } else if (key.equals("Backspace")||key.equals("Esc")) {
                        if (!pending) direct=true;
                        else committed=step(key.equals("Esc")?-2:0xff08,0)[0];
                    } else if (key.equals("Separator")) {
                        if (pending) committed=step(39,0)[0];
                        else committed="'";
                    } else if (key.length()==1 && key.charAt(0)>='a' && key.charAt(0)<='z') {
                        if (last[2].length()<96) committed=step(key.charAt(0),0)[0];
                    } else {
                        // A punctuation key first confirms the current phrase. Do not submit
                        // raw Latin input or an accidental newline if selection is incomplete.
                        if (pending && last.length>4) committed=step(-1,0)[0];
                        if (!active()) {
                            if (key.equals(",")) committed+="，";
                            else direct=true;
                        }
                    }
                }
                // Only the candidate strip displays Rime's syllable separators.
                String raw=last[2];
                String shown=last[1].isEmpty()?raw:last[1];
                String[] next=Arrays.copyOfRange(last,4,last.length);
                reloadIfIdle();
                String result=committed;
                boolean passthrough=direct;
                MAIN.post(() -> {
                    if (epoch!=ticket) return;
                    rawKeys=raw;
                    preedit=shown;
                    words=next;
                    events.changed();
                    if (!result.isEmpty()) events.commit(result);
                    if (passthrough) events.direct(key,ctrl,alt,shift);
                });
            } catch (IOException | RuntimeException | LinkageError e) {
                MAIN.post(() -> {
                    if (ticket==epoch) { stop(); events.unavailable(); }
                });
            }
        });
    }
}
