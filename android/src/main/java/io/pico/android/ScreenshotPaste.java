package io.pico.android;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.*;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.provider.MediaStore;
import java.util.Locale;
import java.util.concurrent.Executor;
import java.util.function.Consumer;

/** On-demand only. A screenshot saved to the gallery need not replace the clipboard. */
final class ScreenshotPaste {
    private static final int REQUEST_IMAGES=804, PICK_IMAGE=805;
    private static final String EXPLAINED="screenshot.explained";
    private static final long RECENT_SECONDS=120;
    private final Ui ui;
    private final Executor workers;
    private final SharedPreferences settings;
    private Uri handled;
    private Request pending;
    private record Request(ClipData clip,Consumer<ClipData> paste){}
    private record Shot(Uri uri,String name,long time){}

    ScreenshotPaste(Ui ui,Executor workers,SharedPreferences settings){
        this.ui=ui;this.workers=workers;this.settings=settings;
    }

    private static String permission(){
        return Build.VERSION.SDK_INT>=33?Manifest.permission.READ_MEDIA_IMAGES:Manifest.permission.READ_EXTERNAL_STORAGE;
    }
    private boolean hasAccess(){
        return ui.checkSelfPermission(permission())==PackageManager.PERMISSION_GRANTED||
            Build.VERSION.SDK_INT>=34 && ui.checkSelfPermission(Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED)==PackageManager.PERMISSION_GRANTED;
    }
    private static boolean file(ClipData clip){
        if(clip!=null)for(int i=0;i<clip.getItemCount();i++){
            Uri uri=clip.getItemAt(i).getUri();
            if(uri!=null && "content".equals(uri.getScheme()))return true;
        }
        return false;
    }
    private boolean live(Request r){return pending==r&&!ui.isFinishing()&&!ui.isDestroyed();}
    private void finish(Request r,ClipData value){
        if(!live(r))return;
        pending=null;
        if(value!=null)r.paste.accept(value);
    }
    private void image(Request r,Uri uri){
        if(!live(r))return;
        if(uri==null||!"content".equals(uri.getScheme())){
            pending=null;ui.toast("未取得可读取的截图");return;
        }
        handled=uri;
        finish(r,ClipData.newRawUri("截图",uri));
    }
    void begin(boolean manual,Consumer<ClipData> paste){
        if(pending!=null){ui.toast("正在准备粘贴");return;}
        ClipData clip;
        try{clip=ui.getSystemService(ClipboardManager.class).getPrimaryClip();}
        catch(SecurityException e){ui.toast("无法读取剪贴板");return;}
        if(clip!=null&&clip.getItemCount()==0)clip=null;
        Request r=pending=new Request(clip,paste);
        if(manual){options(r);return;}
        if(file(clip)){finish(r,clip);return;}
        if(hasAccess()){lookup(r);return;}
        if(!settings.getBoolean(EXPLAINED,false)||clip==null){options(r);return;}
        finish(r,clip);
    }

    private void options(Request r){
        AlertDialog.Builder b=new AlertDialog.Builder(ui).setTitle("粘贴")
                .setOnCancelListener(d->finish(r,null))
                .setNeutralButton("选择图片",(d,w)->pick(r));
        if(r.clip!=null)b.setNegativeButton("粘贴文字",(d,w)->{
            settings.edit().putBoolean(EXPLAINED,true).apply();
            finish(r,r.clip);
        });
        if(!hasAccess()){
            b.setMessage("截图可能只保存在相册。开启识别后，仅在点「粘贴」时查找最近 2 分钟的截图，选中后才上传。也可以长按「粘贴」手动选图。");
            b.setPositiveButton("开启识别",(d,w)->{
                settings.edit().putBoolean(EXPLAINED,true).apply();
                ui.requestPermissions(Build.VERSION.SDK_INT>=34?
                        new String[]{permission(),Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED}:
                        new String[]{permission()},REQUEST_IMAGES);
            });
        }else b.setMessage("选择要粘贴的图片或剪贴板文字。");
        b.show();
    }
    boolean permissionResult(int request){
        if(request!=REQUEST_IMAGES)return false;
        Request r=pending;
        if(r!=null&&live(r)){
            if(hasAccess())lookup(r);
            else {pending=null;ui.toast("未开启截图识别，可长按「粘贴」选图");}
        }
        return true;
    }
    private void pick(Request r){
        Intent pick=Build.VERSION.SDK_INT>=33?new Intent(MediaStore.ACTION_PICK_IMAGES):
                new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE);
        try{ui.startActivityForResult(pick.setType("image/*"),PICK_IMAGE);}
        catch(ActivityNotFoundException ex){pending=null;ui.toast("系统未提供图片选择器");}
    }
    boolean result(int code,int result,Intent intent){
        if(code!=PICK_IMAGE)return false;
        Request r=pending;
        if(r!=null){
            if(result==Activity.RESULT_OK&&intent!=null)image(r,intent.getData());
            else finish(r,null);
        }
        return true;
    }

    private Shot recent(){
        long now=System.currentTimeMillis()/1000;
        Uri collection=MediaStore.Images.Media.EXTERNAL_CONTENT_URI;
        String[] fields={MediaStore.Images.Media._ID,MediaStore.Images.Media.DISPLAY_NAME,
                MediaStore.Images.Media.BUCKET_DISPLAY_NAME,MediaStore.Images.Media.DATE_ADDED};
        String selection="date_added BETWEEN ? AND ? AND _size>0";
        if(Build.VERSION.SDK_INT>=29)selection+=" AND is_pending=0";
        String[] args={Long.toString(now-RECENT_SECONDS),Long.toString(now)};
        try(Cursor cursor=ui.getContentResolver().query(collection,fields,selection,args,"date_added DESC, _id DESC")){
            if(cursor==null)throw new IllegalStateException();
            while(cursor.moveToNext()){
                String name=cursor.getString(1),bucket=cursor.getString(2);
                if(name==null)continue;
                String label=(bucket+" "+name).toLowerCase(Locale.ROOT).replaceAll("[ _-]","");
                if(!label.contains("screenshot")&&!label.contains("screencapture")&&
                        !label.contains("截屏")&&!label.contains("截图"))continue;
                return new Shot(ContentUris.withAppendedId(collection,cursor.getLong(0)),name,cursor.getLong(3));
            }
        }
        return null;
    }
    private void lookup(Request r){
        workers.execute(()->{
            try{
                Shot shot=recent();
                ui.runOnUiThread(()->{
                    if(!live(r))return;
                    if(shot!=null&&!shot.uri.equals(handled))choose(r,shot);
                    else if(r.clip!=null)finish(r,r.clip);
                    else options(r);
                });
            }catch(RuntimeException error){
                ui.runOnUiThread(()->{
                    if(live(r)){pending=null;ui.toast("无法查询最近截图，可长按「粘贴」手动选择");}
                });
            }
        });
    }
    private void choose(Request r,Shot shot){
        String age=android.text.format.DateFormat.format("HH:mm:ss",shot.time*1000).toString();
        AlertDialog.Builder b=new AlertDialog.Builder(ui).setTitle("粘贴什么？")
                .setMessage("刚才的截图  ·  "+age+"\n"+shot.name)
                .setPositiveButton("粘贴截图",(d,w)->image(r,shot.uri))
                .setNeutralButton("取消",(d,w)->finish(r,null))
                .setOnCancelListener(d->finish(r,null));
        if(r.clip!=null)b.setNegativeButton("粘贴文字",(d,w)->{handled=shot.uri;finish(r,r.clip);});
        b.show();
    }
}
