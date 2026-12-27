package dev.relay.ssh;

import android.app.Activity;
import android.os.SystemClock;
import org.json.JSONObject;
import java.util.HashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Foreground, read-only discovery. Only the UI thread touches the directory. */
final class SessionDirectory implements AutoCloseable {
    static final class Listing {
        RelaySessions sessions;
        String note;
        boolean busy;
        long checked;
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
            state=installer==null?RelayInstaller.State.UNAVAILABLE:installer.probe(remote);
        }
        return switch(state){
            case READY,SHARED -> new Listing(RelaySessions.read(remote),null);
            case LEGACY,DIRECT_ONLY -> new Listing(null,"请更新服务以跨设备恢复");
            case UNAVAILABLE -> new Listing(null,"未检测到持久化服务");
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
        String key=RelaySessions.endpoint(owner);
        Listing old=accounts.get(key);
        if(old!=null&&(old.busy||!force&&SystemClock.elapsedRealtime()-old.checked<60000))return;
        if(live==null&&!prompts.canInspect(owner))return;
        Listing task=new Listing(old==null?null:old.sessions,null);
        task.busy=true;
        accounts.put(key,task);
        scans.execute(()->{
            if(closed)return;
            Listing result=inspect(owner,live,state);
            screen.runOnUiThread(()->{
                if(closed||accounts.get(key)!=task)return;
                if(result==null)accounts.remove(key);
                else{
                    result.checked=SystemClock.elapsedRealtime();
                    accounts.put(key,result);
                }
                changed.run();
            });
        });
    }

    void invalidate(JSONObject owner){accounts.remove(RelaySessions.endpoint(owner));}

    @Override public void close(){
        closed=true;
        scans.shutdownNow();
        accounts.clear();
    }
}
