package dev.relay.ssh;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.net.Uri;
import android.text.InputType;
import android.util.Base64;
import android.view.WindowManager;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.Locale;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

final class NativePrompts {
    private static final int PICK_KEY=142;
    private final Activity screen;
    private final Profiles profiles;
    private final Object dialogLock=new Object();
    private volatile CompletableFuture<?> waiting;
    private CompletableFuture<Uri> fileChoice;
    private volatile boolean destroyed;
    private AlertDialog dialog;

    NativePrompts(Activity a, Profiles p) {screen=a; profiles=p;}

    interface Show<T> {void run(CompletableFuture<T> reply);}
    // Wait on the session worker so Android's UI thread can keep processing input.
    private <T> T ask(Show<T> show) throws Exception {
        synchronized(dialogLock){
            if (destroyed) return null;
            CompletableFuture<T> answer=new CompletableFuture<>();
            waiting=answer;
            screen.runOnUiThread(()->{
                if(destroyed||answer.isDone()){answer.complete(null);return;}
                try{show.run(answer);} catch(Exception e){answer.completeExceptionally(e);}
            });
            try{return answer.get(5,TimeUnit.MINUTES);}
            finally{
                waiting=null;
                screen.runOnUiThread(()->{
                    if(dialog!=null){dialog.dismiss();dialog=null;}
                    fileChoice=null;
                });
            }
        }
    }

    void cancel(){
        destroyed=true;
        CompletableFuture<?> f=waiting;
        if(f!=null)f.cancel(false);
        if(dialog!=null)dialog.dismiss();
    }

    void result(int code,int status,Intent data){
        if(code==PICK_KEY && fileChoice!=null)
            fileChoice.complete(status==Activity.RESULT_OK&&data!=null?data.getData():null);
    }

    private byte[] selectKey() throws Exception {
        Uri uri=ask(reply->{
            fileChoice=reply;
            screen.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"),PICK_KEY);
        });
        if(uri==null)return null;
        if(!"content".equals(uri.getScheme()))throw new IOException("请选择本地私钥文件");
        try(InputStream in=screen.getContentResolver().openInputStream(uri);
            ByteArrayOutputStream out=new ByteArrayOutputStream()){
            if(in==null)throw new IOException("读取私钥失败");
            byte[] temp=new byte[4096];
            for(int n;(n=in.read(temp))!=-1;){
                if(out.size()+n>65536)throw new IOException("密钥文件过大");
                out.write(temp,0,n);
            }
            Arrays.fill(temp,(byte)0);
            if(out.size()<32)throw new IOException("密钥文件不完整");
            return out.toByteArray();
        }
    }

    private int dp(int n){return Math.round(n*screen.getResources().getDisplayMetrics().density);}
    private static final class Input {
        final String text;
        final boolean save;
        Input(String text,boolean save){this.text=text;this.save=save;}
    }
    private Input password(String title,String context,boolean key) throws Exception {
        return ask(reply->{
            LinearLayout group=new LinearLayout(screen);
            group.setOrientation(LinearLayout.VERTICAL);
            group.setPadding(dp(21),dp(8),dp(21),dp(5));
            EditText input=new EditText(screen);
            input.setSingleLine();
            input.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_PASSWORD);
            input.setHint(key?"私钥口令，可留空":"SSH 密码");
            CheckBox save=new CheckBox(screen);
            save.setChecked(!key);
            save.setText(key?"加密保存私钥和口令":"连接成功后自动加密保存密码");
            group.addView(input); group.addView(save);
            dialog=new AlertDialog.Builder(screen).setTitle(title).setMessage(context).setView(group)
                    .setNegativeButton("取消",(d,w)->reply.complete(null))
                    .setOnCancelListener(d->reply.complete(null))
                    .setPositiveButton("连接",(d,w)->{
                        reply.complete(new Input(input.getText().toString(),save.isChecked()));
                        input.getText().clear();
                    }).create();
            dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
            dialog.show();
            input.requestFocus();
        });
    }

    final class Auth {
        private final JSONObject profile, pending;
        final Ssh.Host host;
        Auth(JSONObject p, JSONObject data,boolean save) throws Exception {
            profile=p; pending=save?data:null;
            boolean key=p.getString("auth").equals("key");
            String password=data.getString("password");
            host=new Ssh.Host(p.getString("host"),p.getInt("port"),p.getString("user"),
                    key?null:password,key?Base64.decode(data.getString("key"),Base64.NO_WRAP):null,
                    key&&!password.isEmpty()?password:null);
        }
        void persist() throws Exception {if(pending!=null)profiles.remember(profile,pending);}
    }

    Auth login(JSONObject profile,boolean jump) throws Exception {
        boolean key=profile.getString("auth").equals("key");
        JSONObject saved;
        try{saved=profiles.recall(profile);}catch(Exception e){
            throw new IOException("已保存的凭据无法解密，请在服务器菜单中清除后重试");
        }
        if(saved!=null)return new Auth(profile,saved,false);
        String title=(jump?"跳板机 · ":"")+profile.getString("name");
        String context=profile.getString("user")+"@"+profile.getString("host")+":"+profile.getInt("port");
        byte[] privateKey=null;
        if(key){
            Boolean pick=ask(reply->dialog=new AlertDialog.Builder(screen).setTitle(title)
                    .setMessage(context+"\n请选择 SSH 私钥文件。")
                    .setPositiveButton("选择私钥",(d,w)->reply.complete(true))
                    .setNegativeButton("取消",(d,w)->reply.complete(false))
                    .setOnCancelListener(d->reply.complete(false)).show());
            if(!Boolean.TRUE.equals(pick))return null;
            privateKey=selectKey();
            if(privateKey==null)return null;
        }
        try{
            Input val=password(title,context,key);
            if(val==null)return null;
            JSONObject data=new JSONObject().put("password",val.text);
            if(key)data.put("key", Base64.encodeToString(privateKey,Base64.NO_WRAP));
            return new Auth(profile,data,val.save);
        }finally{if(privateKey!=null)Arrays.fill(privateKey,(byte)0);}
    }

    private static String endpoint(String host,int port){
        return "["+host.toLowerCase(Locale.ROOT)+"]:"+port;
    }
    private static String fingerprint(byte[] key) throws Exception {
        return "SHA256:"+Base64.encodeToString(MessageDigest.getInstance("SHA-256").digest(key),
                Base64.NO_WRAP|Base64.NO_PADDING);
    }
    // Background discovery must not enter any of the interactive login paths.
    boolean canInspect(JSONObject owner){
        return owner.optInt("jump")==0 && owner.optBoolean("saved") &&
                profiles.known(endpoint(owner.optString("host"),owner.optInt("port")))!=null;
    }
    Ssh.Host savedHost(JSONObject owner) throws Exception {
        if(!canInspect(owner))return null;
        JSONObject credentials=profiles.recall(owner);
        return credentials==null?null:new Auth(owner,credentials,false).host;
    }
    boolean pinned(String host,int port,byte[] key){
        try{return !destroyed&&fingerprint(key).equals(profiles.known(endpoint(host,port)));}
        catch(Exception failure){return false;}
    }
    private static String account(JSONObject profile){
        return profile.optString("user")+"@"+endpoint(profile.optString("host"),profile.optInt("port"));
    }
    byte[] jumpPassword(JSONObject target,JSONObject gateway) throws Exception {
        if(destroyed||!"password".equals(target.optString("auth"))
                ||target.optInt("jump")!=gateway.optInt("id")||gateway.optInt("jump")!=0)return null;
        String address=endpoint(gateway.optString("host"),gateway.optInt("port"));
        String pin=profiles.known(address);
        if(pin==null||!profiles.get(target.getInt("id")).optBoolean("saved"))return null;
        if(!profiles.allowed(target,gateway,pin)){
            Boolean answer=ask(reply->{
                CheckBox remember=new CheckBox(screen);
                remember.setText("记住此跳板机与目标账号的授权");
                remember.setChecked(false);
                dialog=new AlertDialog.Builder(screen).setTitle("允许跳板机使用目标密码？")
                        .setMessage("跳板机  "+account(gateway)+"\n目标  "+account(target)
                                +"\n\n将通过已验证的 SSH 连接发送已保存的目标密码。跳板机及其管理员可以读取此密码。请仅在信任这台跳板机时允许。")
                        .setView(remember)
                        .setPositiveButton("允许发送",(d,w)->{
                            if(remember.isChecked())profiles.allow(target,gateway,pin);
                            reply.complete(true);
                        })
                        .setNegativeButton("手动输入",(d,w)->reply.complete(false))
                        .setOnCancelListener(d->reply.complete(false)).show();
            });
            if(!Boolean.TRUE.equals(answer))return null;
        }
        if(destroyed||!pin.equals(profiles.known(address)))return null;
        JSONObject saved=profiles.recall(target);
        if(saved==null)return null;
        String password=saved.optString("password","");
        if(password.isEmpty()||password.indexOf('\0')>=0||password.indexOf('\r')>=0||password.indexOf('\n')>=0)return null;
        byte[] secret=password.getBytes(StandardCharsets.UTF_8);
        if(secret.length<=4096)return secret;
        Arrays.fill(secret,(byte)0);
        return null;
    }
    boolean verify(String host,int port,String algorithm,byte[] key) throws Exception {
        String endpoint=endpoint(host,port);
        String fingerprint=fingerprint(key);
        String known=profiles.known(endpoint);
        if(fingerprint.equals(known))return true;
        String text=endpoint+"\n"+algorithm+"\n"+fingerprint;
        if(known!=null){
            ask(reply->dialog=new AlertDialog.Builder(screen).setTitle("主机密钥已改变，连接已阻止")
                    .setMessage(text+"\n\n原指纹\n"+known+"\n\n请向服务器管理员核实。")
                    .setPositiveButton("关闭",(d,w)->reply.complete(false))
                    .setOnCancelListener(d->reply.complete(false)).show());
            return false;
        }
        Boolean confirm=ask(reply->dialog=new AlertDialog.Builder(screen).setTitle("首次连接，请核对主机指纹")
                .setMessage(text+"\n\n确认与服务器提供的指纹相符后再继续。")
                .setPositiveButton("信任并连接",(d,w)->reply.complete(true))
                .setNegativeButton("取消",(d,w)->reply.complete(false))
                .setOnCancelListener(d->reply.complete(false)).show());
        return Boolean.TRUE.equals(confirm)&&profiles.trust(endpoint,fingerprint);
    }
}
