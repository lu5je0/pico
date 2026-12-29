package io.pico.android;

import android.app.Activity;
import android.os.SystemClock;
import org.json.JSONObject;
import java.util.HashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Foreground, read-only discovery. Only the UI thread touches the directory. */
final class SessionDirectory implements AutoCloseable {
    private static final long CACHE_MS=60_000;

    /** At most one follow-up per account, using the latest login. */
    private static final class Refresh {
        final JSONObject owner;
        final Ssh live;
        Refresh(JSONObject owner,Ssh live){this.owner=owner;this.live=live;}
    }

    static final class Listing {
        RelaySessions sessions;
        String note;
        boolean busy;
        long checked;
        private boolean invalidated;
        private Refresh next;
        Listing(RelaySessions sessions,String note){this.sessions=sessions;this.note=note;}
    }

    private final Activity screen;
    private final Profiles profiles;
    private final NativePrompts prompts;
    private final Runnable changed;
    private final ExecutorService scans=Executors.newFixedThreadPool(2);
    private final HashMap<String,Listing> accounts=new HashMap<>();
    private volatile boolean closed;

    SessionDirectory(Activity activity,Profiles profiles,NativePrompts prompts,Runnable changed){
        screen=activity;this.profiles=profiles;this.prompts=prompts;this.changed=changed;
    }

    Listing get(JSONObject owner){return accounts.get(RelaySessions.endpoint(owner));}

    private Listing read(Ssh.Remote remote,RelayInstaller.State state) throws Exception {
        if(state==null){
            RelayInstaller installer=RelayInstaller.detect(screen,remote);
            if(installer==null)return new Listing(null,"持久化服务需要 Linux x86_64 或 aarch64");
            state=installer.probe(remote);
        }
        return switch(state){
            case READY,SHARED -> new Listing(RelaySessions.groups(remote),null);
            case LEGACY,DIRECT_ONLY -> new Listing(null,"请更新服务以跨设备恢复");
            // The probe deliberately treats unknown binaries as unavailable.
            // An older phone may simply not know the desktop's newer release.
            case UNAVAILABLE -> new Listing(null,"未识别服务，请先检查客户端更新");
        };
    }

    private Listing inspect(JSONObject owner,Ssh live,RelayInstaller.State state){
        try{
            if(live!=null)return read(live.firstHop(),state);
            // Re-read before using queued work in case the profile was edited,
            // deleted or had its credentials cleared while another host ran.
            JSONObject current=profiles.get(owner.getInt("id"));
            if(!RelaySessions.endpoint(owner).equals(RelaySessions.endpoint(current)))return null;
            Ssh.Host auth=prompts.savedHost(current);
            if(auth==null||closed||Thread.currentThread().isInterrupted())return null;
            return Ssh.inspect(auth,prompts::pinned,remote->read(remote,null));
        }catch(Exception|LinkageError ignored){
            return new Listing(null,"查询失败，请连接后重试");
        }
    }

    void request(JSONObject owner,Ssh live,RelayInstaller.State state,boolean force){
        if(closed||owner.optInt("jump")!=0)return;
        if(live==null&&!prompts.canInspect(owner))return;
        String key=RelaySessions.endpoint(owner);
        Listing old=accounts.get(key);
        if(old!=null&&old.busy){
            if(force||old.invalidated)old.next=new Refresh(owner,live);
            return;
        }
        if(old!=null&&!force&&SystemClock.elapsedRealtime()-old.checked<CACHE_MS)return;
        Listing task=new Listing(old==null?null:old.sessions,null);
        task.busy=true;
        accounts.put(key,task);
        // A tab's state describes its original login. A manual refresh must
        // also notice installation or upgrade by another device on that login.
        RelayInstaller.State hint=!force&&old==null&&state!=null&&state.shared()?state:null;
        scans.execute(()->{
            if(closed)return;
            Listing result=inspect(owner,live,hint);
            screen.runOnUiThread(()->{
                if(closed||accounts.get(key)!=task)return;
                if(result==null||task.invalidated)accounts.remove(key);
                else{
                    result.checked=SystemClock.elapsedRealtime();
                    accounts.put(key,result);
                }
                if(task.next!=null)request(task.next.owner,task.next.live,null,true);
                changed.run();
            });
        });
    }

    void invalidate(JSONObject owner){
        String key=RelaySessions.endpoint(owner);
        Listing task=accounts.get(key);
        if(task==null||!task.busy){accounts.remove(key);return;}
        // Preserve the in-flight slot so reconnecting cannot start a parallel
        // scan. Its result and any queued request for the previous login expire.
        task.sessions=null;
        task.invalidated=true;
        task.next=null;
    }

    @Override public void close(){
        closed=true;
        scans.shutdownNow();
        accounts.clear();
    }
}
