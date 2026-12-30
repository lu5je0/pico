package io.pico.android;

import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ContentResolver;
import android.database.Cursor;
import android.net.Uri;
import android.os.CancellationSignal;
import android.provider.OpenableColumns;
import android.text.format.Formatter;
import android.webkit.MimeTypeMap;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import com.jcraft.jsch.Channel;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.IOException;
import java.io.InputStream;
import java.net.Socket;
import java.util.ArrayList;
import java.util.concurrent.Executor;
import java.util.concurrent.TimeUnit;
import java.util.function.BiConsumer;

/** Snapshot the URI grants while focused. No reads from a later clipboard. */
final class FilePaste extends PasteStream {
    private final Ui ui;
    private final Executor workers;
    private final ArrayList<Uri> files=new ArrayList<>();
    private final ArrayList<String> names=new ArrayList<>();
    private final CancellationSignal signal=new CancellationSignal();
    private final BiConsumer<String,String> finished;
    private final ProgressBar bar;
    private final TextView label,position;
    private final AlertDialog dialog;
    private volatile Channel channel;
    private volatile Socket socket;
    private volatile boolean done;
    private boolean timeout;

    FilePaste(Ui ui,Executor workers,ClipData clip,BiConsumer<String,String> finished){
        this.ui=ui;
        this.workers=workers;
        this.finished=finished;
        for(int i=0;i<clip.getItemCount();i++) {
            Uri uri=clip.getItemAt(i).getUri();
            if(uri!=null && ContentResolver.SCHEME_CONTENT.equals(uri.getScheme()))files.add(uri);
        }
        LinearLayout box=ui.col();
        ui.pad(box,22,14);
        label=ui.name("正在读取剪贴板…",15,Ui.FG);
        bar=new ProgressBar(ui,null,android.R.attr.progressBarStyleHorizontal);
        bar.setIndeterminate(true);
        position=ui.text("",14,Ui.DIM);
        ui.add(box,label,-1,32);ui.add(box,bar,-1,18);ui.add(box,position,-1,32);
        dialog=new AlertDialog.Builder(ui).setTitle("粘贴文件").setView(box)
                .setNegativeButton("取消",(d,w)->cancel()).setOnCancelListener(d->cancel()).create();
        dialog.setCanceledOnTouchOutside(false);
    }

    private String metadata() throws Exception {
        if(files.isEmpty()||files.size()>64)throw new IOException("一次可粘贴 1 至 64 个文件");
        ContentResolver resolver=ui.getContentResolver();
        JSONArray items=new JSONArray();
        for(Uri uri:files){
            signal.throwIfCanceled();
            String name=null;
            long size=-1;
            try(Cursor c=resolver.query(uri,new String[]{OpenableColumns.DISPLAY_NAME,OpenableColumns.SIZE},
                     null,null,null,signal)) {
                if(c!=null&&c.moveToFirst()){
                    int a=c.getColumnIndex(OpenableColumns.DISPLAY_NAME),b=c.getColumnIndex(OpenableColumns.SIZE);
                    if(a>=0)name=c.getString(a);
                    if(b>=0&&!c.isNull(b))size=c.getLong(b);
                }
            }
            if(name==null||name.isEmpty())name="clipboard";
            if(!name.contains(".")){
                String ext=MimeTypeMap.getSingleton().getExtensionFromMimeType(resolver.getType(uri));
                if(ext!=null)name+="."+ext;
            }
            if(name.length()>256)throw new IOException("剪贴板文件名过长");
            names.add(name);
            JSONObject item=new JSONObject().put("name",name);
            if(size>=0)item.put("size",size);
            items.put(item);
        }
        return items.toString();
    }

    @Override InputStream open(int i) throws IOException {
        return ui.getContentResolver().openInputStream(files.get(i));
    }
    @Override void progress(int i,long bytes,long total,long speed){
        String name=names.get(i);
        ui.runOnUiThread(()->{
            if(done||cancelled)return;
            label.setText((i+1)+" / "+files.size()+"   "+name);
            bar.setIndeterminate(total<0);
            int percent=total<=0?100:(int)Math.min(100,100.0*bytes/total);
            bar.setProgress(percent);
            position.setText((total>=0?percent+"%   ·   ":"")+Formatter.formatFileSize(ui,bytes)
                    +(total>=0?" / "+Formatter.formatFileSize(ui,total):"")
                    +(speed>0?"   ·   "+Formatter.formatFileSize(ui,speed)+"/s":""));
        });
    }
    private void disconnect(){
        Channel c=channel;
        if(c!=null)c.disconnect();
        Socket s=socket;
        if(s!=null)try{s.close();}catch(IOException ignored){}
    }
    private final Runnable check=new Runnable(){
        @Override public void run(){
            if(done)return;
            if(System.nanoTime()-activity>TimeUnit.SECONDS.toNanos(30)){
                timeout=true;
                cancel();
            }else ui.root.postDelayed(this,1000);
        }
    };
    void cancel(){
        if(done||cancelled)return;
        cancelled=true;
        dialog.dismiss();
        workers.execute(()->{signal.cancel();closeSource();});
        // Allow Rust to remove partial uploads first. Bound a stalled network read.
        ui.root.postDelayed(()->{if(!done&&!ui.isDestroyed())workers.execute(this::disconnect);},1500);
    }
    void start(Ssh ssh,TermuxSession task,String jumpSession){
        dialog.show();
        ui.root.postDelayed(check,1000);
        workers.execute(()->{
            String result=null,error=null;
            try {
                String json=metadata();
                signal.throwIfCanceled();
                if(task!=null){
                    socket=task.fileSocket();
                    result=copy(json,true,socket.getInputStream(),socket.getOutputStream());
                }else{
                    channel=ssh.pasteChannel(jumpSession);
                    InputStream in=channel.getInputStream();
                    java.io.OutputStream out=channel.getOutputStream();
                    channel.connect(10000);
                    result=copy(json,false,in,out);
                }
            }catch(Exception ex){
                error=task!=null?"无法写入 Termux 临时目录":jumpSession!=null
                        ?"粘贴失败，请检查跳板机 pico-server 1.3.13 和目标机 SFTP":"粘贴失败，请检查文件权限和目标机 SFTP";
                if(ex instanceof SecurityException)error="没有读取剪贴板文件的权限";
            }finally{disconnect();}
            String text=result,message=error;
            ui.runOnUiThread(()->{
                done=true;
                ui.root.removeCallbacks(check);
                if(ui.isDestroyed())return;
                dialog.dismiss();
                finished.accept(cancelled?null:text,timeout?"粘贴超时":cancelled?null:message);
            });
        });
    }
}
