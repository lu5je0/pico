package io.pico.android;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ContentResolver;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.SystemClock;
import android.provider.OpenableColumns;
import android.text.format.Formatter;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import java.io.*;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import java.util.function.BooleanSupplier;

/** A single foreground document picker. The caller never sees a local filesystem path. */
final class TransferFiles {
    private final Ui ui;
    private Port owner;
    private int request=1200;
    private CompletableFuture<Uri> pending;
    private AlertDialog dialog;
    private ProgressBar bar;
    private TextView position;

    TransferFiles(Ui ui) { this.ui=ui; }

    boolean result(int code,int result,Intent data){
        if(code!=request||pending==null)return false;
        Uri uri=result==Activity.RESULT_OK&&data!=null?data.getData():null;
        pending.complete(uri!=null&&"content".equals(uri.getScheme())?uri:null);
        pending=null;
        return true;
    }
    void dismiss(){
        if(pending!=null){pending.complete(null);pending=null;}
        if(dialog!=null)dialog.dismiss();
        owner=null;dialog=null;bar=null;position=null;
    }

    final class Port implements Zmodem.Listener {
        private final String server;
        private final TerminalView terminal;
        private final Ssh ssh;
        private final BooleanSupplier foreground;
        private final Zmodem protocol=new Zmodem(this);
        private volatile boolean closed;
        private volatile File staged;
        private volatile Uri target;
        private long reported;
        private boolean uploading;

        Port(String label,TerminalView view,Ssh ssh,BooleanSupplier foreground) {
            server=label;
            terminal=view;
            this.ssh=ssh;
            this.foreground=foreground;
        }
        @Override public void send(byte[] bytes) { if(!closed&&!terminal.previewing())ssh.send(bytes); }
        @Override public void terminal(byte[] bytes) { if(!closed)terminal.feed(bytes); }
        void feed(byte[] bytes){if(!closed)protocol.feed(bytes);}
        void setOwner(boolean active){if(!closed)protocol.setOwner(active);}
        boolean busy(){return protocol.busy();}
        void close(){
            closed=true;
            protocol.close();
            ui.runOnUiThread(()->{if(owner==this)dismiss();});
        }

        private Uri pick(String filename,long size) throws IOException {
            CompletableFuture<Uri> answer=new CompletableFuture<>();
            uploading=filename==null;
            reported=0;
            ui.runOnUiThread(()->{
                if(owner!=null||closed||terminal.previewing()||!foreground.getAsBoolean()||!ui.hasWindowFocus()||ui.isFinishing()){
                    answer.complete(null);return;
                }
                owner=this;
                pending=answer;
                request=request==64000?1200:request+1;
                Intent picker=new Intent(uploading?Intent.ACTION_OPEN_DOCUMENT:Intent.ACTION_CREATE_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE).setType(uploading?"*/*":"application/octet-stream");
                if(!uploading)picker.putExtra(Intent.EXTRA_TITLE,filename);
                String question=uploading?"选择要上传到 "+server+" 的文件。":
                        server+" 发来文件\n"+filename+"  ·  "+Formatter.formatFileSize(ui,size);
                dialog=new AlertDialog.Builder(ui).setTitle(uploading?"上传文件":"接收文件")
                        .setMessage(question).setNegativeButton("取消",(d,w)->answer.complete(null))
                        .setOnCancelListener(d->answer.complete(null))
                        .setPositiveButton(uploading?"选择文件":"另存为",(d,w)->{
                            if(owner!=this||closed||answer.isDone())return;
                            try {ui.startActivityForResult(picker,request);}
                            catch(RuntimeException unsupported){answer.complete(null);}
                        }).show();
            });
            try{return answer.get(4,TimeUnit.MINUTES);}
            catch(InterruptedException e){Thread.currentThread().interrupt();throw new InterruptedIOException();}
            catch(Exception e){throw new IOException("文件选择已结束",e);}
        }

        public OutputStream receive(String name,long bytes) throws IOException {
            Uri dest=pick(name,bytes);
            if(dest==null||closed)return null;
            if(bytes>ui.getCacheDir().getUsableSpace()-1024*1024)throw new IOException("剩余空间不足");
            target=dest;
            staged=File.createTempFile("zmodem-", ".part",ui.getCacheDir());
            return new BufferedOutputStream(new FileOutputStream(staged),65536);
        }

        public Zmodem.Upload upload() throws IOException {
            Uri src=pick(null,0);
            if(src==null||closed)return null;
            ContentResolver resolver=ui.getContentResolver();
            String name="upload.bin";
            long size=-1;
            try(Cursor c=resolver.query(src,new String[]{OpenableColumns.DISPLAY_NAME,OpenableColumns.SIZE},null,null,null)){
                if(c!=null&&c.moveToFirst()){
                    int n=c.getColumnIndex(OpenableColumns.DISPLAY_NAME),s=c.getColumnIndex(OpenableColumns.SIZE);
                    if(n>=0&&!c.isNull(n))name=c.getString(n);
                    if(s>=0&&!c.isNull(s))size=c.getLong(s);
                }
            }
            InputStream in=resolver.openInputStream(src);
            if(in==null)throw new IOException("无法读取文件");
            if(size<0){
                try(InputStream stream=in){
                    staged=File.createTempFile("zmodem-", ".part",ui.getCacheDir());
                    try(OutputStream out=new FileOutputStream(staged)){copy(stream,out);}
                }
                size=staged.length();
                in=new FileInputStream(staged);
            }
            return new Zmodem.Upload(name,size,new BufferedInputStream(in,65536));
        }
        private void copy(InputStream from, OutputStream to) throws IOException {
            byte[] buffer=new byte[65536];
            for(int n;(n=from.read(buffer))!=-1;){
                if(closed||Thread.currentThread().isInterrupted())throw new InterruptedIOException();
                to.write(buffer,0,n);
            }
        }

        public void progress(String name,long current,long total) {
            long now=SystemClock.uptimeMillis();
            if(current<total&&now-reported<90)return;
            reported=now;
            ui.runOnUiThread(()->{
                if(owner!=this||closed||ui.isFinishing())return;
                if(bar==null){
                    LinearLayout box=ui.col();
                    ui.pad(box,22,14);
                    ui.add(box,ui.name(name,15,Ui.FG),-1,32);
                    bar=new ProgressBar(ui,null,android.R.attr.progressBarStyleHorizontal);
                    position=ui.text("",14,Ui.DIM);
                    ui.add(box,bar,-1,18);ui.add(box,position,-1,32);
                    dialog=new AlertDialog.Builder(ui).setTitle(uploading?"正在上传":"正在接收")
                            .setView(box).setCancelable(false).setNegativeButton("取消传输",(d,w)->protocol.cancel()).show();
                }
                int percent=total==0?100:(int)(100.0*current/total);
                bar.setProgress(percent);
                position.setText(percent+"%   ·   "+Formatter.formatFileSize(ui,current)+" / "+Formatter.formatFileSize(ui,total));
            });
        }
        public void finished(boolean success,String detail) {
            File tmp=staged;
            Uri dest=target;
            target=null;staged=null;
            String result=detail;
            try {
                if(success&&tmp!=null&&dest!=null){
                    // Only export data after the remote checksum was verified.
                    try(InputStream in=new FileInputStream(tmp);
                        OutputStream out=ui.getContentResolver().openOutputStream(dest,"w")){
                        if(out==null)throw new IOException();
                        copy(in,out);
                    }
                }
            } catch(IOException|RuntimeException e){result="接收完成，但无法写入所选位置";}
            finally { if(tmp!=null)tmp.delete(); }
            String notice=result;
            ui.runOnUiThread(()->{
                if(owner==this)dismiss();
                if(!closed&&!ui.isFinishing()&&!notice.isEmpty())ui.toast(notice);
            });
        }
    }
}
