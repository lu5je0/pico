package io.pico.android;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;

import org.json.JSONArray;
import org.json.JSONObject;

import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Server metadata and per-profile encrypted credentials are stored separately. */
final class Profiles {
    private static final String ALIAS = "io.pico.android.credentials.1";
    private final SharedPreferences prefs;
    Profiles(Context ctx) {
        prefs = ctx.getSharedPreferences("profiles", Context.MODE_PRIVATE);
        // Drop obsolete per-route choices from 0.1.8 without touching pins or credentials.
        SharedPreferences.Editor cleanup=null;
        for(String key:prefs.getAll().keySet())if(key.startsWith("jumpConsent.")){
            if(cleanup==null)cleanup=prefs.edit();
            cleanup.remove(key);
        }
        if(cleanup!=null)cleanup.apply();
    }

    synchronized JSONArray list() throws Exception {
        JSONArray all = new JSONArray(prefs.getString("list", "[]"));
        for (int i=0; i<all.length(); i++) {
            JSONObject item = all.getJSONObject(i);
            // Older clients stored a "普通 SSH" decision for the target.
            // The gateway now has its own opt-out, independent of that choice.
            if(item.optInt("jump")!=0)item.put("persistent",item.optBoolean("jumpPersistent",true));
            item.put("saved", prefs.contains(secret(item)));
        }
        return all;
    }

    synchronized JSONObject backup() throws Exception {
        JSONArray servers=list();
        for(int i=0;i<servers.length();i++){
            JSONObject server=servers.getJSONObject(i);
            if(!server.getBoolean("saved"))continue;
            JSONObject credentials=recall(server);
            if(credentials==null)throw new IllegalStateException("凭据无法读取");
            server.put("credentials",credentials);
        }
        JSONObject pins=new JSONObject();
        for(String key:prefs.getAll().keySet())
            if(key.startsWith("trust."))pins.put(key.substring(6),prefs.getString(key,null));
        return new JSONObject().put("servers",servers).put("fingerprints",pins)
                .put("nextId",prefs.getInt("next",1));
    }

    synchronized JSONObject get(int id) throws Exception {
        JSONArray all = list();
        for (int i=0; i<all.length(); i++)
            if (all.getJSONObject(i).getInt("id") == id) return all.getJSONObject(i);
        throw new IllegalArgumentException("找不到服务器");
    }

    private static String field(JSONObject in, String key) throws Exception {
        String s = in.getString(key).trim();
        if (s.length()==0 || s.length()>255 || s.matches(".*[\\p{Cntrl}].*"))
            throw new IllegalArgumentException("名称、地址或用户名不正确");
        return s;
    }

    private static JSONObject profile(JSONObject in,int id) throws Exception {
        int port=in.getInt("port"),jump=in.optInt("jump");
        String host = field(in, "host");
        if (host.startsWith("[") && host.endsWith("]")) host=host.substring(1,host.length()-1);
        if (host.isEmpty() || host.matches(".*[\\s/@?#].*") || port<1 || port>65535)
            throw new IllegalArgumentException("请填写主机地址和正确的端口");
        JSONObject item = new JSONObject()
                .put("id",id).put("name",field(in,"name")).put("host",host)
                .put("user",field(in,"user")).put("jump",jump).put("port",port)
                .put("persistent",in.optBoolean("persistent",true))
                .put("auth","key".equals(in.optString("auth"))?"key":"password");
        if(jump!=0)item.put("jumpPersistent",item.getBoolean("persistent"));
        return item;
    }

    synchronized int save(String json) throws Exception {
        JSONObject in = new JSONObject(json);
        int id=in.optInt("id",0), jump=in.optInt("jump");
        if (jump!=0 && (jump==id || get(jump).optInt("jump")!=0))
            throw new IllegalArgumentException("跳板机必须是另一台直连服务器");
        JSONArray all = list();
        int index = all.length();
        SharedPreferences.Editor ed = prefs.edit();
        if (id==0) {
            id=prefs.getInt("next",1);
            ed.putInt("next",id+1);
        } else {
            for (int i=0; i<all.length(); i++) {
                JSONObject item=all.getJSONObject(i);
                if(item.getInt("id")==id) index=i;
                if(jump!=0 && item.optInt("jump")==id)
                    throw new IllegalArgumentException("其他服务器正在使用此跳板机");
            }
            if(index==all.length()) throw new IllegalArgumentException("服务器已删除");
        }
        JSONObject item=profile(in,id);
        if (index<all.length() && !scope(item).equals(scope(all.getJSONObject(index))))
            ed.remove(secret(item));
        all.put(index,item);
        if (!ed.putString("list", all.toString()).commit()) throw new IllegalStateException("无法保存");
        return id;
    }

    synchronized void installed(JSONObject target,JSONObject owner) throws Exception {
        JSONObject current=get(target.getInt("id"));
        if(RelaySessions.sameProfile(target,current)&&RelaySessions.sameProfile(owner,get(owner.getInt("id"))))
            save(current.put("persistent",true).toString());
    }

    synchronized void delete(int id) throws Exception {
        JSONArray all = list();
        int index = -1;
        for(int i=0;i<all.length();i++){
            JSONObject h=all.getJSONObject(i);
            if(h.optInt("jump")==id) throw new IllegalArgumentException("请先更改引用此跳板机的服务器");
            if(h.getInt("id")==id) index=i;
        }
        if(index<0) return;
        String key = secret(all.getJSONObject(index));
        all.remove(index);
        if(!prefs.edit().remove(key).putString("list",all.toString()).commit())
            throw new IllegalStateException("未能删除服务器");
    }

    private static String secret(JSONObject h) { return "auth."+h.optInt("id"); }
    private static String scope(JSONObject h) {
        return new JSONArray().put(h.optInt("id")).put(h.optString("host")).put(h.optInt("port"))
                .put(h.optString("user")).put(h.optString("auth")).toString();
    }
    synchronized void forget(int id){ prefs.edit().remove("auth."+id).apply(); }

    // Re-check both stored identities and the route immediately before decryption.
    synchronized byte[] savedJumpPassword(JSONObject target,JSONObject gateway) throws Exception {
        int jump=target.getInt("jump");
        if(jump==0||jump!=gateway.getInt("id")||!"password".equals(target.getString("auth")))return null;
        JSONObject current=get(target.getInt("id")),owner=get(jump);
        if(!current.optBoolean("persistent",true)||current.optInt("jump")!=jump||owner.optInt("jump")!=0
                ||!scope(current).equals(scope(target))||!scope(owner).equals(scope(gateway)))return null;
        JSONObject saved=recall(current);
        return saved==null?null:Ssh.passwordBytes(saved.optString("password",""));
    }

    private static synchronized SecretKey androidKey() throws Exception {
        KeyStore store=KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        if(store.containsAlias(ALIAS))return (SecretKey)store.getKey(ALIAS,null);
        KeyGenerator gen=KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES,"AndroidKeyStore");
        gen.init(new KeyGenParameterSpec.Builder(ALIAS,KeyProperties.PURPOSE_ENCRYPT|KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setKeySize(256)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build());
        return gen.generateKey();
    }

    synchronized JSONObject recall(JSONObject h) throws Exception {
        String data=prefs.getString(secret(h),null);
        if(data==null||!scope(h).equals(scope(get(h.getInt("id")))))return null;
        String[] parts=data.split(":",2);
        Cipher c=Cipher.getInstance("AES/GCM/NoPadding");
        c.init(Cipher.DECRYPT_MODE,androidKey(),new GCMParameterSpec(128,Base64.decode(parts[0],Base64.NO_WRAP)));
        c.updateAAD(scope(h).getBytes(StandardCharsets.UTF_8));
        byte[] bytes=c.doFinal(Base64.decode(parts[1],Base64.NO_WRAP));
        try {return new JSONObject(new String(bytes,StandardCharsets.UTF_8));}
        finally {Arrays.fill(bytes,(byte)0);}
    }

    synchronized void remember(JSONObject h,JSONObject value) throws Exception {
        if(!scope(h).equals(scope(get(h.getInt("id")))))return;
        if(!prefs.edit().putString(secret(h),encrypt(h,value)).commit())
            throw new IllegalStateException("凭据保存失败");
    }

    private static String encrypt(JSONObject h,JSONObject value) throws Exception {
        Cipher c=Cipher.getInstance("AES/GCM/NoPadding");
        c.init(Cipher.ENCRYPT_MODE,androidKey());
        c.updateAAD(scope(h).getBytes(StandardCharsets.UTF_8));
        byte[] plain=value.toString().getBytes(StandardCharsets.UTF_8);
        try {
            return Base64.encodeToString(c.getIV(),Base64.NO_WRAP)+":"+
                    Base64.encodeToString(c.doFinal(plain),Base64.NO_WRAP);
        } finally {Arrays.fill(plain,(byte)0);}
    }
    // Validate the whole graph and encrypt every credential under this app's
    // Keystore alias before committing any profile. Never merge trust stores.
    synchronized void restore(JSONObject backup) throws Exception {
        if(list().length()!=0)throw new IllegalStateException();
        JSONArray input=backup.getJSONArray("servers"),clean=new JSONArray();
        java.util.Map<Integer,Integer> routes=new java.util.HashMap<>();
        int next=backup.getInt("nextId");
        if(next<=0||next==Integer.MAX_VALUE)throw new IllegalArgumentException();
        SharedPreferences.Editor ed=prefs.edit().clear();
        for(int i=0;i<input.length();i++){
            JSONObject raw=input.getJSONObject(i);
            int id=raw.getInt("id"),jump=raw.getInt("jump");
            if(id<=0||id>=next||routes.put(id,jump)!=null)throw new IllegalArgumentException();
            JSONObject item=profile(raw,id);
            if(!item.getString("auth").equals(raw.getString("auth")))throw new IllegalArgumentException();
            if(raw.getBoolean("saved")){
                JSONObject credentials=raw.getJSONObject("credentials");
                credentials.getString("password");
                if(item.getString("auth").equals("key")&&Base64.decode(credentials.getString("key"),Base64.NO_WRAP).length==0)
                    throw new IllegalArgumentException();
                ed.putString(secret(item),encrypt(item,credentials));
            }
            clean.put(item);
        }
        for(int first:routes.values())if(first!=0&&routes.getOrDefault(first,-1)!=0)
            throw new IllegalArgumentException();
        JSONObject pins=backup.getJSONObject("fingerprints");
        for(java.util.Iterator<String> it=pins.keys();it.hasNext();){
            String endpoint=it.next(),pin=pins.getString(endpoint);
            if(!pin.matches("SHA256:[A-Za-z0-9+/]{43}")||
                    (known(endpoint)!=null&&!pin.equals(known(endpoint))))throw new IllegalArgumentException();
            ed.putString("trust."+endpoint,pin);
        }
        if(!ed.putInt("next",next).putString("list",clean.toString()).commit())
            throw new IllegalStateException();
    }
    String known(String endpoint){return prefs.getString("trust."+endpoint,null);}
    synchronized boolean trust(String endpoint,String fingerprint) {
        String existing=known(endpoint);
        return existing!=null ? existing.equals(fingerprint)
                : prefs.edit().putString("trust."+endpoint,fingerprint).commit();
    }
}
