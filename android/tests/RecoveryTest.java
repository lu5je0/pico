package io.pico.android;

import org.json.JSONObject;
import org.json.JSONArray;
import java.io.ByteArrayOutputStream;
import java.util.ArrayList;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Base64;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Tests the Android transport without a device or any real SSH accounts. */
public final class RecoveryTest implements Ssh.Listener {
    private static final String ID="a".repeat(32);
    private final byte[] pin;
    private final String mode;
    private final CountDownLatch done=new CountDownLatch(1);
    private JSONObject first;
    private RelaySessions.RemoteJump remoteJump;
    private byte[] supplied;
    private boolean connected,failed,requested,received,ordinary;
    private final ArrayList<String> preview=new ArrayList<>();
    private final ByteArrayOutputStream output=new ByteArrayOutputStream();
    private final RelayViewport decoder=new RelayViewport(output::writeBytes,
            (c,r,owner)->preview.add(c+"x"+r+" "+owner+" "+output.size()));

    RecoveryTest(String mode,byte[] pin){this.mode=mode;this.pin=pin;}
    @Override public boolean verify(String host,int port,String algorithm,byte[] raw){
        return !mode.equals("wrong-pin")&&Arrays.equals(pin,raw);
    }
    @Override public boolean resuming(){return mode.equals("resume")||mode.equals("view-resume");}
    @Override public String deviceName(){return "小米 ' $1";}
    @Override public boolean viewport(){return mode.startsWith("view-");}
    @Override public String prepareRelay(Ssh.Remote remote) throws Exception {
        if(mode.equals("ordinary"))return null;
        if(resuming()){
            RelaySessions.Entry fresh=RelaySessions.read(remote).find(ID);
            require(remoteJump==null?fresh!=null:remoteJump.matches(first,fresh));
        }
        return ID;
    }
    @Override public Ssh.Host targetCredentials(Ssh.Host endpoint){
        ordinary=true;
        return null; // Stop before the direct-tcpip connection, with no password handoff.
    }
    @Override public byte[] jumpPassword(){
        requested=true;
        return supplied=mode.equals("manual")?null:Ssh.passwordBytes("临时 mock $'42");
    }
    @Override public void jumpPasswordFailed(){failed=true;}
    @Override public void connected(){connected=true;}
    @Override public void data(byte[] bytes){received=true;if(viewport())decoder.feed(bytes);}
    @Override public void ended(String reason){done.countDown();}

    private static void require(boolean test){if(!test)throw new AssertionError();}
    private static JSONObject profile(int id,String host,String user,int port,int jump) throws Exception {
        return new JSONObject().put("id",id).put("host",host).put("user",user).put("port",port).put("jump",jump);
    }
    private static void routes(RelaySessions result) throws Exception {
        JSONObject gate=profile(10,"gateway","me",22,0);
        JSONObject target=profile(11,"box.local","dev",2222,10);
        require(RelaySessions.sameProfile(target,new JSONObject(target.toString()).put("saved",true)));
        for(Object[] field:new Object[][]{{"host","elsewhere"},{"port",22},{"user","root"},
                {"jump",0},{"name","new"},{"auth","key"},{"persistent",false}}){
            JSONObject edit=new JSONObject(target.toString()).put((String)field[0],field[1]);
            require(!RelaySessions.sameProfile(target,edit));
        }
        JSONObject moved=profile(10,"other","me",22,0);
        require(!RelaySessions.sameProfile(gate,moved));
        require(!RelaySessions.route(target,gate).equals(RelaySessions.route(target,moved)));
        RelaySessions.Entry box=result.find(ID);
        require(result.items.size()==24&&box.clients==2&&result.items.get(0)==box);
        require(box.creator.equals("测试手机"));
        require(RelaySessions.creator(RelaySessions.deviceHex("手机".repeat(15))).equals("手机".repeat(10)+"手"));
        require(RelaySessions.creator("0a").isEmpty());
        require(box.matches(target,gate));
        require(!box.matches(gate,gate));
        require(!box.matches(target,profile(20,"other","me",22,0)));
        require(!box.matches(profile(11,"box.local","root",2222,10),gate));
        require(!box.matches(profile(11,"box.local","dev",22,10),gate));
        require(!box.matches(profile(11,"other","dev",2222,10),gate));
        RelaySessions.Entry direct=result.find("b".repeat(32));
        require(direct.clients==0&&direct.matches(gate,gate)&&!direct.matches(target,gate));
        require(!direct.matches(profile(20,"gateway","other",22,0),gate));
        // A remote jump can only resume its original PTY on the same first
        // hop, even if another host returned a matching session identifier.
        RelaySessions.RemoteJump jump=new RelaySessions.RemoteJump(gate,box);
        require(jump.matches(gate,box)&&!jump.matches(gate,null)&&!jump.matches(gate,direct));
        // A new tab must never log into the gateway in place of a resumed jump.
        JSONObject otherRoute=profile(12,"box.local","dev",2222,20);
        require(jump.savedTarget(gate,Arrays.asList(gate,otherRoute))==null);
        require(jump.savedTarget(gate,Arrays.asList(gate,otherRoute,target))==target);
        require(jump.savedTarget(profile(10,"other","me",22,0),Arrays.asList(target))==null);
        require(!jump.matches(target,box)&&!jump.matches(profile(10,"other","me",22,0),box));
        require(!jump.matches(profile(10,"gateway","me",23,0),box));
        require(!jump.matches(profile(10,"gateway","other",22,0),box));
        try{new RelaySessions.RemoteJump(gate,direct);throw new AssertionError();}
        catch(IllegalArgumentException expected){}
        JSONObject updated=new JSONObject().put("id",ID).put("pid",box.pid).put("host",box.host)
                .put("user",box.user).put("port",box.port).put("clients",0)
                .put("rows",38).put("cols",125).put("last_activity",100);
        require(jump.matches(gate,new RelaySessions.Entry(updated)));
        String group="d".repeat(32);
        String layoutList="{\"version\":1,\"sessions\":["+updated+","+
            new JSONObject(updated.toString()).put("id","b".repeat(32))+"]}\nPICO-LAYOUTS-1\n"+
            ID+" "+group+" 1R550U340\n"+"b".repeat(32)+" "+group+" 0R550D340\n";
        RelaySessions grouped=RelaySessions.groups((cmd,stdin)->{
            require(cmd.equals(Ssh.GROUP_LIST)&&stdin.length==0);
            return layoutList;
        });
        RelaySessions.Entry top=grouped.find(ID),bottom=grouped.find("b".repeat(32));
        require(top.group.equals(group)&&bottom.group.equals(group)&&top.focus&&!bottom.focus);
        require(top.position().equals("右上")&&bottom.position().equals("右下"));
        JSONArray rows=new JSONArray();
        for(RelaySessions.Entry r:new RelaySessions.Entry[]{bottom,top,top})
            rows.put(new JSONArray().put("host").put(r.id).put(r.group).put(r.path).put(r.focus).put(r==bottom));
        JSONObject bucket=new JSONArray(RelaySessions.splitPlan(new JSONObject().put("groups",rows).toString())).getJSONObject(0);
        require(bucket.getJSONArray("members").toString().equals("[1,0]")&&bucket.getInt("focus")==0);
        PaneTree<String> tree=PaneTree.restore(Arrays.asList("a","b","c"),new JSONArray().put("L370").put("R370U640").put("R370D640"));
        require(tree.root.getJSONObject("Split").getBoolean("vertical"));
        require(tree.paths.getString(2).equals("R370D640"));
        tree=tree.resize(new JSONArray(),0.45).split("b","d",false);
        require(tree.paths.getString(2).equals("R450U640D500"));
        require(tree.remove("d").paths.getString(1).equals("R450U640"));
        require(RelayViewport.groupSize(4,320,640)==0x81408280);
        require(RelayViewport.groupSize(5,320,640)==0&&RelayViewport.groupSize(0,320,640)==0);
        require(top.matches(target,gate)&&jump.matches(gate,top));
        for(Object[] field:new Object[][]{{"pid",box.pid+1},{"id","a".repeat(31)+"b"},
                {"host","localhost"},{"user","other"},{"port",22}}){
            JSONObject changed=new JSONObject(updated.toString()).put((String)field[0],field[1]);
            require(!jump.matches(gate,new RelaySessions.Entry(changed)));
        }
        for(String bad:new String[]{"{\"version\":2,\"sessions\":[]}",
                "{\"version\":1,\"sessions\":[{\"id\":\"bad\"}]}",
                "{\"version\":1,\"sessions\":[]}trailing"}){
            try{new RelaySessions(bad);throw new AssertionError();}
            catch(Exception expected){}
        }
    }
    private void run(Ssh.Host gateway,RelaySessions listing) throws Exception {
        Ssh.Host target=new Ssh.Host(mode.equals("invalid")?"bad;host":"box.local",2222,"dev",null,null,null);
        try(Ssh ssh=new Ssh(this)){
            if(mode.equals("view-resume")){
                // No target profile. The loopback fixture must still see
                // just a fresh list and a PTY resume, never a jump or shell.
                first=profile(10,gateway.host,gateway.user,gateway.port,0);
                remoteJump=new RelaySessions.RemoteJump(first,listing.find(ID));
                ssh.connect(gateway,null,80,24);
            }else if(mode.equals("direct")||mode.equals("view-direct"))ssh.connect(gateway,null,80,24);
            else ssh.connect(target,gateway,80,24);
            require(done.await(10,TimeUnit.SECONDS));
        }
        require(ordinary==mode.equals("ordinary"));
        require(connected==!(mode.equals("invalid")||mode.equals("wrong-pin")||ordinary)&&received==connected);
        require(requested==(mode.equals("manual")||mode.equals("password")||mode.equals("rejected")||mode.equals("view-jump")));
        require(failed==mode.equals("rejected"));
        if(supplied!=null)require(Arrays.equals(supplied,new byte[supplied.length]));
        if(viewport()){
            require(preview.equals(java.util.List.of("144x51 false 0","80x24 true 3")));
            require(output.toString(StandardCharsets.UTF_8).equals("你OK"));
        }
    }
    private static void viewportRecords(){
        String tag="\033]777;PawSSH;size;";
        String before="\033[34m你🙂\033[0m\033]0;demo\007\033_Ga=T;AAAA\033\\";
        String after="\033[6n中文";
        byte[] stream=(before+tag+"512;256;0\007"+after+tag+"63;27;1\007done").getBytes(StandardCharsets.UTF_8);
        for(int n=1;n<=stream.length;n++){
            var output=new ByteArrayOutputStream();
            var modes=new ArrayList<String>();
            var decoder=new RelayViewport(output::writeBytes,(c,r,owner)->
                    modes.add(c+"x"+r+" "+owner+" "+output.toString(StandardCharsets.UTF_8)));
            for(int i=0;i<stream.length;i+=n)decoder.feed(Arrays.copyOfRange(stream,i,Math.min(stream.length,i+n)));
            require(modes.equals(java.util.List.of("512x256 false "+before,"63x27 true "+before+after)));
            require(output.toString(StandardCharsets.UTF_8).equals(before+after+"done"));
        }
        for(String invalid:new String[]{"0;1;1","513;2;1","12;257;0","1;1;2","1;2;10",";2;0","1;2;0;","99999999999;0;1","x;1;0"}){
            var output=new ByteArrayOutputStream();
            var decoder=new RelayViewport(output::writeBytes,(c,r,owner)->{throw new AssertionError();});
            byte[] data=(tag+invalid+"\007tail").getBytes(StandardCharsets.UTF_8);
            for(byte b:data)decoder.feed(new byte[]{b});
            require(Arrays.equals(data,output.toByteArray()));
        }
        require(RelayViewport.fit(600,300,1200,300)==.5f);
        require(RelayViewport.fit(600,300,600,1200)==.25f);
        require(RelayViewport.fit(600,300,300,150)==1f);
    }

    private static void backoff(){
        Reconnect r=new Reconnect();
        long now=0;
        for(int seconds:new int[]{1,2,4,8,15,15}){
            r.schedule(now);
            require(r.pending()&&r.remaining(now)==seconds*1000L);
            now+=seconds*1000L;
            require(r.remaining(now)==0);
            r.cancel();
            require(!r.pending());
        }
        r.schedule(now);
        r.available(now);
        require(r.pending()&&r.remaining(now)==0);
        r.connected(now);
        now+=5000;
        r.schedule(now);
        require(r.remaining(now)==2000);
        r.connected(now);
        now+=30000;
        r.schedule(now);
        require(r.remaining(now)==1000);
        r.reset();
        r.available(now);
        require(!r.pending());
        require(Ssh.retryable(new java.net.SocketTimeoutException()));
        require(Ssh.retryable(new com.jcraft.jsch.JSchException("connection is closed by foreign host")));
        require(!Ssh.retryable(new com.jcraft.jsch.JSchException("Auth fail for methods 'password'")));
        require(!Ssh.retryable(new com.jcraft.jsch.JSchException("HostKey has been changed")));
    }

    public static void main(String[] args) throws Exception {
        backoff();
        viewportRecords();
        for(String bad:new String[]{"","\n","bad\rvalue","bad\0value","x".repeat(4097),"中".repeat(1366)})
            require(Ssh.passwordBytes(bad)==null);
        require(Ssh.passwordBytes("x".repeat(4096)).length==4096);
        require(Arrays.equals(Ssh.passwordBytes(" 保留 空格 ")," 保留 空格 ".getBytes(StandardCharsets.UTF_8)));
        byte[] pin=Base64.getDecoder().decode(args[1]);
        Ssh.Host gateway=new Ssh.Host("127.0.0.1",Integer.parseInt(args[0]),"fixture","test",null,null);
        try{
            Ssh.inspect(gateway,(h,p,key)->false,RelaySessions::read);
            throw new AssertionError("unknown fingerprint accepted");
        }catch(com.jcraft.jsch.JSchException expected){}
        RelaySessions listing=Ssh.inspect(gateway,(h,p,key)->Arrays.equals(pin,key),RelaySessions::read);
        routes(listing);
        for(String mode:new String[]{"password","rejected","manual","resume","direct","invalid","ordinary","wrong-pin",
                                    "view-resume","view-direct","view-jump"})
            new RecoveryTest(mode,pin).run(gateway,listing);
    }
}
