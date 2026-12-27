package dev.relay.ssh;

import org.json.JSONObject;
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
    private byte[] supplied;
    private boolean connected,failed,requested,received;

    RecoveryTest(String mode,byte[] pin){this.mode=mode;this.pin=pin;}
    @Override public boolean verify(String host,int port,String algorithm,byte[] raw){return Arrays.equals(pin,raw);}
    @Override public boolean resuming(){return mode.equals("resume");}
    @Override public String prepareRelay(Ssh.Remote remote) throws Exception {
        if(resuming())require(RelaySessions.read(remote).find(ID)!=null);
        return ID;
    }
    @Override public byte[] jumpPassword(){
        requested=true;
        return supplied=mode.equals("manual")?null:"临时 mock $'42".getBytes(StandardCharsets.UTF_8);
    }
    @Override public void jumpPasswordFailed(){failed=true;}
    @Override public void connected(){connected=true;}
    @Override public void data(byte[] bytes){received=true;}
    @Override public void ended(String reason){done.countDown();}

    private static void require(boolean test){if(!test)throw new AssertionError();}
    private static JSONObject profile(int id,String host,String user,int port,int jump) throws Exception {
        return new JSONObject().put("id",id).put("host",host).put("user",user).put("port",port).put("jump",jump);
    }
    private static void routes(RelaySessions result) throws Exception {
        JSONObject gate=profile(10,"gateway","me",22,0);
        JSONObject target=profile(11,"box.local","dev",2222,10);
        RelaySessions.Entry box=result.find(ID);
        require(result.items.size()==24&&box.clients==2&&result.items.get(0)==box);
        require(box.matches(target,gate));
        require(!box.matches(gate,gate));
        require(!box.matches(target,profile(20,"other","me",22,0)));
        require(!box.matches(profile(11,"box.local","root",2222,10),gate));
        require(!box.matches(profile(11,"box.local","dev",22,10),gate));
        require(!box.matches(profile(11,"other","dev",2222,10),gate));
        RelaySessions.Entry direct=result.find("b".repeat(32));
        require(direct.clients==0&&direct.matches(gate,gate)&&!direct.matches(target,gate));
        require(!direct.matches(profile(20,"gateway","other",22,0),gate));
        for(String bad:new String[]{"{\"version\":2,\"sessions\":[]}",
                "{\"version\":1,\"sessions\":[{\"id\":\"bad\"}]}",
                "{\"version\":1,\"sessions\":[]}trailing"}){
            try{new RelaySessions(bad);throw new AssertionError();}
            catch(Exception expected){}
        }
    }
    private void run(Ssh.Host gateway) throws Exception {
        Ssh.Host target=new Ssh.Host(mode.equals("invalid")?"bad;host":"box.local",2222,"dev",null,null,null);
        try(Ssh ssh=new Ssh(this)){
            if(mode.equals("direct"))ssh.connect(gateway,null,80,24);
            else ssh.connect(target,gateway,80,24);
            require(done.await(10,TimeUnit.SECONDS));
        }
        require(connected==!mode.equals("invalid")&&received==connected);
        require(requested==(mode.equals("manual")||mode.equals("password")||mode.equals("rejected")));
        require(failed==mode.equals("rejected"));
        if(supplied!=null)require(Arrays.equals(supplied,new byte[supplied.length]));
    }

    public static void main(String[] args) throws Exception {
        byte[] pin=Base64.getDecoder().decode(args[1]);
        Ssh.Host gateway=new Ssh.Host("127.0.0.1",Integer.parseInt(args[0]),"fixture","test",null,null);
        try{
            Ssh.inspect(gateway,(h,p,key)->false,RelaySessions::read);
            throw new AssertionError("unknown fingerprint accepted");
        }catch(com.jcraft.jsch.JSchException expected){}
        routes(Ssh.inspect(gateway,(h,p,key)->Arrays.equals(pin,key),RelaySessions::read));
        for(String mode:new String[]{"password","rejected","manual","resume","direct","invalid"})
            new RecoveryTest(mode,pin).run(gateway);
    }
}
