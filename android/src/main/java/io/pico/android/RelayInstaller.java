package io.pico.android;

import android.content.Context;
import android.util.Base64;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.HashMap;
import java.util.Locale;

/** Only the authenticated first hop can host the embedded program and user unit. */
final class RelayInstaller {
    // APK assets are immutable for the life of this process. Only cache the
    // local probe text, never the remote service's state or response.
    private static final HashMap<String,byte[]> probes=new HashMap<>();
    private final Context context;
    private final String arch;

    private RelayInstaller(Context context,String arch){
        this.context=context;
        this.arch=arch;
    }

    static byte[] asset(Context context,String path) throws IOException {
        try(InputStream in=context.getAssets().open("relay/"+path);
            ByteArrayOutputStream out=new ByteArrayOutputStream()){
            byte[] block=new byte[32768];
            for(int n;(n=in.read(block))!=-1;)out.write(block,0,n);
            return out.toByteArray();
        }
    }
    private String script(String name) throws IOException {
        return new String(asset(context,name), StandardCharsets.UTF_8);
    }
    private static String hex(byte[] content) throws Exception {
        StringBuilder result=new StringBuilder();
        for(byte b:MessageDigest.getInstance("SHA-256").digest(content))
            result.append(String.format(Locale.ROOT,"%02x",b&255));
        return result.toString();
    }

    static RelayInstaller detect(Context ctx,Ssh.Remote channel) throws Exception {
        String platform=channel.exec("uname -sm",new byte[0]);
        String abi=switch(platform){
            case "Linux x86_64","Linux amd64" -> "x86_64";
            case "Linux aarch64","Linux arm64" -> "aarch64";
            default -> null;
        };
        return abi==null?null:new RelayInstaller(ctx.getApplicationContext(),abi);
    }

    enum State {
        READY, SHARED, LEGACY, DIRECT_ONLY, UNAVAILABLE;
        boolean shared(){return this==READY||this==SHARED;}
    }

    private byte[] probeScript() throws Exception {
        synchronized(probes){
            byte[] text=probes.get(arch);
            if(text==null){
                String digest=hex(asset(context,"pico-server-"+arch));
                text=script("probe.sh").replace("__RELAY_SHA256__",digest).getBytes(StandardCharsets.UTF_8);
                probes.put(arch,text);
            }
            return text;
        }
    }

    State probe(Ssh.Remote channel) throws Exception {
        String status=channel.exec("sh -s",probeScript());
        channel.legacyPath(status.startsWith("OLD_"));
        if(status.startsWith("OLD_"))status=status.substring(4);
        return switch(status){
            case "RELAY_READY" -> State.READY;
            case "RELAY_SHARED" -> State.SHARED;
            case "RELAY_LEGACY" -> State.LEGACY;
            case "RELAY_DIRECT" -> State.DIRECT_ONLY;
            case "RELAY_INSTALL" -> State.UNAVAILABLE;
            default -> throw new IOException("无法确认服务状态");
        };
    }
    boolean install(Ssh.Remote channel) throws Exception {
        String install=script("install.sh")
                .replace("__RELAY_PROGRAM_B64__",Base64.encodeToString(asset(context,"pico-server-"+arch),Base64.NO_WRAP))
                .replace("__RELAY_UNIT_B64__",Base64.encodeToString(asset(context,"pico-server.service"),Base64.NO_WRAP));
        String result=channel.exec("sh -s",install.getBytes(StandardCharsets.UTF_8));
        if(result.equals("RELAY_PENDING"))return false;
        if(!result.equals("RELAY_READY"))throw new IOException("用户服务未启动");
        channel.legacyPath(false);
        return true;
    }
}
