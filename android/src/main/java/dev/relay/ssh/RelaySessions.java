package dev.relay.ssh;

import org.json.JSONArray;
import org.json.JSONObject;
import java.io.IOException;
import java.util.ArrayList;
import java.util.Locale;

/** A listing belongs to one authenticated first-hop account. Never construct
 * a login endpoint from remote metadata, even when joining an unsaved route. */
final class RelaySessions {
    static { System.loadLibrary("picocore"); }

    private static native String parseListing(String json);
    private static native boolean matchesTarget(String row, boolean via, String host, String user, int port);
    private static native boolean sameJump(String selected, String fresh);

    static String endpoint(JSONObject host){
        return new JSONArray().put(host.optString("user")).put(host.optString("host").toLowerCase(Locale.ROOT))
                .put(host.optInt("port")).toString();
    }

    static String route(JSONObject target,JSONObject owner){
        return new JSONArray().put(endpoint(owner)).put(target.optInt("jump")==0?"":endpoint(target)).toString();
    }

    static final class Entry {
        final String id,host,user;
        final int pid,port,clients,rows,cols;
        final long activity;
        private final String wire;

        // Only the canonical output of parseListing is used for display.
        // The immutable wire row is rechecked by the native matcher on resume.
        Entry(JSONObject item) throws Exception {
            wire=item.toString();
            id=item.getString("id");
            host=item.getString("host");
            user=item.getString("user");
            port=item.getInt("port");
            clients=item.getInt("clients");
            rows=item.getInt("rows");
            cols=item.getInt("cols");
            activity=item.getLong("last_activity");
            pid=item.getInt("pid");
        }

        boolean matches(JSONObject target,JSONObject owner){
            if(owner.optInt("jump")!=0)return false;
            int jump=target.optInt("jump");
            if(jump==0)return endpoint(target).equals(endpoint(owner))
                    &&matchesTarget(wire,false,"","",0);
            return jump==owner.optInt("id")&&matchesTarget(wire,true,
                    target.optString("host"),target.optString("user"),target.optInt("port"));
        }

        String destination(){
            String address=host.indexOf(':')<0?host:"["+host+"]";
            return user+"@"+address+(port==22?"":":"+port);
        }
    }

    /** A jump not present in local profiles is resume-only on its original
     * gateway. The PTY's dimensions, activity and viewer count can change. */
    static final class RemoteJump {
        final Entry selected;
        private final String gateway;

        RemoteJump(JSONObject first,Entry selected){
            if(first.optInt("jump")!=0||selected.port==0)throw new IllegalArgumentException();
            this.selected=selected;
            gateway=endpoint(first);
        }

        boolean owns(JSONObject first){
            return first.optInt("jump")==0&&gateway.equals(endpoint(first));
        }

        JSONObject savedTarget(JSONObject first,Iterable<JSONObject> profiles){
            if(!owns(first))return null;
            for(JSONObject target:profiles)if(selected.matches(target,first))return target;
            return null;
        }

        boolean matches(JSONObject first,Entry fresh){
            return owns(first)&&fresh!=null&&sameJump(selected.wire,fresh.wire);
        }
    }

    final ArrayList<Entry> items=new ArrayList<>();
    RelaySessions(String json) throws Exception {
        String canonical=parseListing(json);
        if(canonical==null)throw new IOException("无法识别远端会话列表");
        JSONArray list=new JSONArray(canonical);
        for(int i=0;i<list.length();i++)items.add(new Entry(list.getJSONObject(i)));
        items.sort((a,b)->Long.compare(b.activity,a.activity));
    }
    static RelaySessions read(Ssh.Remote remote) throws Exception {
        return new RelaySessions(remote.exec(Ssh.LIST_RELAY,new byte[0]));
    }
    Entry find(String id){
        for(Entry item:items)if(item.id.equals(id))return item;
        return null;
    }
}
