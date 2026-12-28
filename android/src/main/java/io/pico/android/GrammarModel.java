package io.pico.android;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.os.Build;
import android.util.Base64;
import org.json.JSONObject;

import java.io.*;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.security.DigestOutputStream;
import java.security.MessageDigest;
import java.security.Signature;
import java.security.cert.CertificateFactory;
import java.util.Locale;
import java.util.function.IntConsumer;

/** The signed feed can only replace one fixed Octagram data file. */
final class GrammarModel {
    static final String NAME="wanxiang-lts-zh-hans.gram";
    private static final int MAX_SIZE=512*1024*1024;
    final int code;
    final long size;
    final String version, digest;

    static File file(Context ctx){return new File(RimeEngine.profile(ctx),NAME);}
    static SharedPreferences prefs(Context ctx){return ctx.getSharedPreferences("grammar",Context.MODE_PRIVATE);}

    @SuppressWarnings("deprecation")
    private GrammarModel(Context ctx,JSONObject json) throws Exception {
        code=json.getInt("version_code");
        size=json.getLong("size");
        version=json.getString("version_name");
        digest=json.getString("sha256");
        if(code<1||size<=44||size>MAX_SIZE||!version.matches("[A-Za-z0-9._-]{1,64}")
                ||!digest.matches("[0-9a-f]{64}"))throw new IOException("模型清单格式不正确");
        int flags=Build.VERSION.SDK_INT>=28?PackageManager.GET_SIGNING_CERTIFICATES:PackageManager.GET_SIGNATURES;
        android.content.pm.Signature[] signers=ReleaseSource.signers(
                ctx.getPackageManager().getPackageInfo(ctx.getPackageName(),flags));
        if(signers==null||signers.length!=1)throw new IOException("无法确认应用签名");
        Signature verifier=Signature.getInstance("SHA256withRSA");
        verifier.initVerify(CertificateFactory.getInstance("X.509").generateCertificate(
                new ByteArrayInputStream(signers[0].toByteArray())));
        String canonical="pawssh-wanxiang-v1\n"+code+"\n"+version+"\n"+size+"\n"+digest+"\n";
        verifier.update(canonical.getBytes(StandardCharsets.UTF_8));
        if(!verifier.verify(Base64.decode(json.getString("signature"),Base64.NO_WRAP)))
            throw new IOException("模型清单签名不匹配");
        SharedPreferences prefs=prefs(ctx);
        int installed=prefs.getInt("code",0);
        if(code<installed||code==installed&&!digest.equals(prefs.getString("digest","")))
            throw new IOException("模型版本与已安装记录冲突");
    }

    static GrammarModel check(Context ctx,ReleaseSource job) throws IOException {
        ByteArrayOutputStream data=new ByteArrayOutputStream();
        job.fetch("model.json",data,0,null);
        try{return new GrammarModel(ctx,new JSONObject(data.toString("UTF-8")));}
        catch(IOException e){throw e;}
        catch(Exception e){throw new IOException("无法验证模型清单",e);}
    }

    boolean installed(Context ctx){
        return prefs(ctx).getInt("code",0)==code&&file(ctx).length()==size;
    }

    void download(Context ctx,ReleaseSource job,IntConsumer progress) throws Exception {
        File dir=RimeEngine.profile(ctx);
        if(!dir.isDirectory()&&!dir.mkdirs()&&!dir.isDirectory())throw new IOException("无法创建模型目录");
        // Discard partial downloads left behind by process termination.
        File[] old=dir.listFiles(f->f.getName().startsWith("model-")&&f.getName().endsWith(".part"));
        if(old!=null)for(File f:old)if(System.currentTimeMillis()-f.lastModified()>3600000L)f.delete();
        if(dir.getUsableSpace()<size+16*1024*1024)throw new IOException("存储空间不足，无法下载模型");
        File part=File.createTempFile("model-",".part",dir);
        try{
            MessageDigest sha=MessageDigest.getInstance("SHA-256");
            try(FileOutputStream out=new FileOutputStream(part)){
                job.fetch("wanxiang-lts-zh-hans-"+code+".gram",new DigestOutputStream(out,sha),size,progress);
                out.getFD().sync();
            }
            StringBuilder hex=new StringBuilder();
            for(byte b:sha.digest())hex.append(String.format(Locale.ROOT,"%02x",b&255));
            if(part.length()!=size||!digest.contentEquals(hex))throw new IOException("模型校验失败，原有文件已保留");
            byte[] header=new byte[44];
            try(DataInputStream in=new DataInputStream(new FileInputStream(part))){in.readFully(header);}
            ByteBuffer metadata=ByteBuffer.wrap(header).order(ByteOrder.LITTLE_ENDIAN);
            if(!new String(header,0,32,StandardCharsets.US_ASCII).startsWith("Rime::Grammar/1.0\0")
                    ||metadata.getInt(40)!=4||44+4L*metadata.getInt(36)!=size)
                throw new IOException("模型与当前输入引擎不兼容");
            job.ensureActive();
            // The active engine may still have the old inode mapped.
            if(!part.renameTo(file(ctx)))throw new IOException("无法保存语法模型");
            prefs(ctx).edit().putInt("code",code).putString("version",version).putString("digest",digest).apply();
        }finally{part.delete();}
    }
}
