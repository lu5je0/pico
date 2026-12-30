package io.pico.android;

import android.app.Activity;
import org.json.JSONObject;
import java.util.HashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Foreground, read-only discovery. Only the UI thread touches the directory. */
final class SessionDirectory implements AutoCloseable {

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
        long started;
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

    private Listing read(Ssh.Remote remote) throws Exception {
        RelayInstaller installer=RelayInstaller.detect(screen,remote);
        if(installer==null)return new Listing(null,"持久化服务需要 Linux x86_64 或 aarch64");
        RelayInstaller.State state=installer.probe(remote);
        return switch(state){
            case READY,SHARED -> new Listing(RelaySessions.groups(remote),null);
            case LEGACY,DIRECT_ONLY -> new Listing(null,"请更新服务以跨设备恢复");
            // The probe deliberately treats unknown binaries as unavailable.
            // An older phone may simply not know the desktop's newer release.
            case UNAVAILABLE -> new Listing(null,"未识别服务，请先检查客户端更新");
        };
    }

    private Listing inspect(JSONObject owner,Ssh live){
        try{
            if(live!=null)return read(live.firstHop());
            // Re-read before using queued work in case the profile was edited,
            // deleted or had its credentials cleared while another host ran.
            JSONObject current=profiles.get(owner.getInt("id"));
            if(!RelaySessions.endpoint(owner).equals(RelaySessions.endpoint(current)))return null;
            Ssh.Host auth=prompts.savedHost(current);
            if(auth==null||closed||Thread.currentThread().isInterrupted())return null;
            return Ssh.inspect(auth,prompts::pinned,this::read);
        }catch(Exception|LinkageError ignored){
            return new Listing(null,"查询失败，请连接后重试");
        }
    }

    void request(JSONObject owner,Ssh live){request(owner,live,false);}

    void request(JSONObject owner,Ssh live,boolean background){
        if(closed||owner.optInt("jump")!=0)return;
        if(live==null&&!prompts.canInspect(owner)){invalidate(owner);return;}
        String key=RelaySessions.endpoint(owner);
        Listing old=accounts.get(key);
        if(old!=null&&old.busy){
            if(background&&!old.invalidated)return;
            old.invalidated=true;
            old.next=new Refresh(owner,live);
            return;
        }
        Listing task=new Listing(background&&old!=null?old.sessions:null,null);
        task.started=System.nanoTime();
        task.busy=true;
        accounts.put(key,task);
        scans.execute(()->{
            if(closed)return;
            Listing result=inspect(owner,live);
            screen.runOnUiThread(()->{
                if(closed||accounts.get(key)!=task)return;
                if(result==null||task.invalidated)accounts.remove(key);
                else {
                    result.started=task.started;
                    accounts.put(key,result);
                }
                if(task.next!=null)request(task.next.owner,task.next.live);
                changed.run();
            });
        });
    }

    // Scope results to a single visible recovery sheet and one refresh.
    // Keep only the in-flight slots until their workers finish.
    void clear(){
        accounts.values().removeIf(task->{
            if(!task.busy)return true;
            task.sessions=null;
            task.invalidated=true;
            task.next=null;
            return false;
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
