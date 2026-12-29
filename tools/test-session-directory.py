"""Offline JDK test for Android discovery. The test host accepts read-only probes only."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "android/src/main/java/io/pico/android"

STUBS = {
    "Context.java": """
package android.content;
public class Context {
    public Context getApplicationContext(){return this;}
    public Context getAssets(){return this;}
    public java.io.InputStream open(String path) {
        String text=switch(path){
            case "relay/probe.sh" -> "probe __RELAY_SHA256__";
            case "relay/pico-server-x86_64" -> "test binary";
            default -> throw new AssertionError("Unexpected asset "+path);
        };
        return new java.io.ByteArrayInputStream(text.getBytes());
    }
}
""",
    "Activity.java": """
package android.app;
import java.util.concurrent.*;
public class Activity extends android.content.Context {
    public final BlockingQueue<Runnable> ui=new LinkedBlockingQueue<>();
    public void runOnUiThread(Runnable callback){ui.add(callback);}
    public void complete() throws Exception {
        Runnable job=ui.poll(3,TimeUnit.SECONDS);
        if(job==null)throw new AssertionError("Missing UI callback");
        job.run();
    }
}
""",
    "SystemClock.java": """
package android.os;
public class SystemClock {
    public static long now=1;
    public static long elapsedRealtime(){return now;}
}
""",
    "Base64.java": """
package android.util;
public class Base64 {
    public static final int NO_WRAP=0;
    public static String encodeToString(byte[] data,int flags){
        throw new AssertionError("Discovery attempted installation");
    }
}
""",
    "JSONObject.java": """
package org.json;
public class JSONObject {
    public int optInt(String key){return key.equals("id")?1:0;}
    public int getInt(String key){return optInt(key);}
}
""",
    "SessionDirectoryTest.java": """
package io.pico.android;
import android.app.Activity;
import android.os.SystemClock;
import org.json.JSONObject;
import java.util.concurrent.*;

class Profiles {JSONObject get(int id){return new JSONObject();}}
class NativePrompts {
    boolean canInspect(JSONObject owner){return true;}
    Ssh.Host savedHost(JSONObject owner){return new Ssh.Host();}
    boolean pinned(String host,int port,byte[] fingerprint){return true;}
}
class RelaySessions {
    static String endpoint(JSONObject owner){return "first-hop";}
    static RelaySessions groups(Ssh.Remote remote) throws Exception{
        remote.exec("list --json",new byte[0]);return new RelaySessions();
    }
}
class Ssh {
    interface Remote {default void legacyPath(boolean old){} String exec(String command,byte[] data) throws Exception;}
    interface PinCheck {boolean accept(String host,int port,byte[] fingerprint);}
    interface Inspection<T> {T read(Remote channel) throws Exception;}
    static class Host {}
    static <T> T inspect(Host owner,PinCheck pins,Inspection<T> query){
        throw new AssertionError("Should reuse the authenticated login");
    }
    volatile int probes,lists;
    String status="RELAY_READY";
    Remote firstHop(){
        return (command,input)->switch(command){
            case "uname -sm" -> "Linux x86_64";
            case "sh -s" -> {
                if(!new String(input).matches("probe [a-f0-9]{64}"))throw new AssertionError();
                probes++;yield status;
            }
            case "list --json" -> {lists++;yield "";}
            default -> throw new AssertionError(command);
        };
    }
}
public class SessionDirectoryTest {
    public static void main(String[] args) throws Exception{
        Activity screen=new Activity();
        JSONObject host=new JSONObject();
        var stale=RelayInstaller.State.UNAVAILABLE;
        Ssh first=new Ssh(),next=new Ssh();
        try(var d=new SessionDirectory(screen,new Profiles(),new NativePrompts(),()->{})){
            d.request(host,first,stale,false);
            screen.complete();
            assert first.probes==1 && first.lists==1 && d.get(host).sessions!=null;
            d.request(host,first,stale,false);
            assert !d.get(host).busy;
            first.status="RELAY_INSTALL";
            d.request(host,first,RelayInstaller.State.READY,true);
            screen.complete();
            assert first.probes==2 && first.lists==1 && d.get(host).note.contains("请先检查客户端更新");

            // Hold UI completion to make every click land during the same scan.
            d.request(host,first,stale,true);
            for(int i=0;i<50;i++)d.request(host,first,stale,true);
            next.status="RELAY_SHARED";
            d.request(host,next,stale,true);
            screen.complete();
            assert d.get(host).busy;
            screen.complete();
            assert first.probes==3 && next.probes==1 && next.lists==1;
            assert !d.get(host).busy && d.get(host).sessions!=null;

            // An invalidated login may finish late, but cannot overwrite its successor.
            d.request(host,first,stale,true);
            d.invalidate(host);
            d.request(host,next,stale,true);
            screen.complete();
            assert d.get(host).busy && d.get(host).sessions==null;
            screen.complete();
            assert next.probes==2 && next.lists==2 && d.get(host).sessions!=null;
            SystemClock.now+=60_001;
            d.request(host,first,RelayInstaller.State.LEGACY,false);
            screen.complete();
            assert first.probes==5 && first.lists==1;
            assert screen.ui.isEmpty() && !d.get(host).busy;
        }
        System.out.println("SessionDirectory: fresh probe, cooldown, coalescing and invalidation passed");
    }
}
""",
}

if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pico-discovery-") as temp:
        for name, code in STUBS.items():
            (Path(temp) / name).write_text(code, encoding="utf-8")
        subprocess.run(["javac", "--release", "17", "-encoding", "UTF-8", "-d", temp,
                        SOURCE / "SessionDirectory.java", SOURCE / "RelayInstaller.java",
                        *STUBS], cwd=temp, check=True)
        subprocess.run(["java", "-ea", "-cp", temp, "io.pico.android.SessionDirectoryTest"],
                       cwd=temp, timeout=10, check=True)
