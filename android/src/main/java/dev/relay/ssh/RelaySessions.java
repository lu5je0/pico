package dev.relay.ssh;

import org.json.JSONArray;
import org.json.JSONObject;
import org.json.JSONTokener;
import java.io.IOException;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.Locale;

/** A listing belongs to one authenticated first-hop account. Never construct
 * a login endpoint from remote metadata, even when joining an unsaved route. */
final class RelaySessions {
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
        Entry(JSONObject item) throws Exception {
            id=string(item,"id");
            host=string(item,"host");
            user=string(item,"user");
            port=(int)number(item,"port",0,65535);
            clients=(int)number(item,"clients",0,16);
            rows=(int)number(item,"rows",1,65535);
            cols=(int)number(item,"cols",1,65535);
            activity=number(item,"last_activity",1,Long.MAX_VALUE);
            pid=(int)number(item,"pid",1,Integer.MAX_VALUE);
            if(!id.matches("[a-f0-9]{32}"))throw invalid();
            if(port==0){
                if(!host.isEmpty()||!user.isEmpty())throw invalid();
            }else if(!host.matches("[A-Za-z0-9._:][A-Za-z0-9._:-]{0,254}")
                    ||!user.matches("[A-Za-z0-9._][A-Za-z0-9._-]{0,254}"))throw invalid();
        }

        boolean matches(JSONObject target,JSONObject owner){
            if(owner.optInt("jump")!=0)return false;
            int jump=target.optInt("jump");
            if(jump==0)return port==0&&endpoint(target).equals(endpoint(owner));
            return jump==owner.optInt("id")&&port!=0&&port==target.optInt("port")
                    &&host.equalsIgnoreCase(target.optString("host"))&&user.equals(target.optString("user"));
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

        boolean matches(JSONObject first,Entry fresh){
            return owns(first)&&fresh!=null&&selected.id.equals(fresh.id)&&selected.pid==fresh.pid
                    &&selected.port==fresh.port&&selected.user.equals(fresh.user)&&selected.host.equals(fresh.host);
        }
    }

    private static IOException invalid(){return new IOException("无法识别远端会话列表");}
    private static String string(JSONObject item,String key) throws Exception {
        if(item.get(key) instanceof String value)return value;
        throw invalid();
    }
    private static long number(JSONObject item,String key,long min,long max) throws Exception {
        Object raw=item.get(key);
        if(!(raw instanceof Integer)&&!(raw instanceof Long))throw invalid();
        long value=((Number)raw).longValue();
        if(value<min||value>max)throw invalid();
        return value;
    }

    final ArrayList<Entry> items=new ArrayList<>();
    RelaySessions(String json) throws Exception {
        if(json.length()>65536)throw invalid();
        JSONTokener tokens=new JSONTokener(json);
        JSONObject root=new JSONObject(tokens);
        if(tokens.nextClean()!=0)throw invalid();
        number(root,"version",1,1);
        JSONArray list=root.getJSONArray("sessions");
        if(list.length()>24)throw invalid();
        HashSet<String> ids=new HashSet<>();
        for(int i=0;i<list.length();i++){
            Entry entry=new Entry(list.getJSONObject(i));
            if(!ids.add(entry.id))throw invalid();
            items.add(entry);
        }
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
