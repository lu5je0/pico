package io.pico.android;

import android.content.Intent;
import android.net.Uri;
import android.provider.Settings;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import androidx.core.content.FileProvider;

import java.io.File;
import java.io.IOException;
import java.util.Locale;
import java.util.concurrent.Executor;

import static io.pico.android.Ui.*;

/** User-initiated updates. All transfers and package inspection run off the UI thread. */
final class UpdatePanel {
    static final int INSTALL_PERMISSION = 301;
    private final Ui ui;
    private final Executor worker;
    private final UpdateSources sources;
    private LinearLayout body;
    private ReleaseSource active;
    private ReleaseSource.Release release;
    private File ready;
    private boolean connected, awaitingPermission;
    private LinearLayout modelBox;
    private TextView modelStatus;
    private ProgressBar modelProgress;
    private ReleaseSource modelJob;
    private GrammarModel model;
    private int modelPercent;
    private String modelNote="";

    UpdatePanel(Ui ui, Executor worker) {
        this.ui = ui;
        this.worker = worker;
        this.sources = new UpdateSources(ui);
    }

    void open(boolean connected) {
        ui.sheet("检查更新", false);
        this.connected = connected;
        sources.addRow(this::editSources);
        body = ui.col();
        ui.pad(body, 3, 4);
        ui.add(ui.sheetBody, body, -1, -2);
        ui.gap(ui.sheetBody,12);
        modelBox=ui.col();
        ui.add(ui.sheetBody,modelBox,-1,-2);
        check();
    }

    private void editSources() {
        if (awaitingPermission || (active != null && release != null) || (modelJob != null && model != null)) {
            ui.toast("请先完成或取消下载");
            return;
        }
        sources.edit(() -> {
            // Ignore callbacks from the old source, including an in-flight model check.
            if (modelJob != null) modelJob.cancel();
            modelJob = null;
            if (body != null) open(connected);
        });
    }

    // Checking either manifest never downloads the corresponding payload.
    private void checkModel(){
        if(modelJob!=null){showModel();return;}
        model=null;
        modelNote="";
        ReleaseSource job=modelJob=new ReleaseSource(ui,sources.current());
        showModel();
        worker.execute(()->{
            try{
                GrammarModel info=GrammarModel.check(ui,job);
                ui.runOnUiThread(()->{
                    if(modelJob!=job)return;
                    model=info;
                    modelJob=null;
                    showModel();
                });
            }catch(Exception e){modelError(job,e);}
        });
    }

    private void showModel(){
        if(modelBox==null)return;
        modelBox.removeAllViews();
        modelProgress=null;
        LinearLayout row=ui.row();
        ui.pad(row,14,12);
        row.setBackground(ui.rounded(0xff333330,15));
        ui.add(row,ui.badge("key",BLUE),42,42);
        ui.gap(row,12);
        LinearLayout info=ui.col();
        ui.add(info,ui.heading("万象语法模型",16),-1,25);
        boolean current=model!=null&&model.installed(ui);
        String installed=GrammarModel.file(ui).isFile()?GrammarModel.prefs(ui).getString("version",""):"";
        String state=installed.isEmpty()?"未下载":(RimeEngine.modelLoaded()?"已启用  ·  ":"已安装  ·  ")+installed;
        if(modelJob!=null&&model==null)state="正在检查模型版本…";
        else if(modelJob!=null)state="正在下载  "+modelPercent+"%";
        else if(current)state+="  ·  最新";
        modelStatus=ui.name(state,13,DIM);
        ui.add(info,modelStatus,-1,23);
        ui.add(row,info,0,-2,1);
        ui.add(modelBox,row,-1,-2);
        if(modelJob!=null&&model!=null){
            ProgressBar bar=modelProgress=new ProgressBar(ui,null,android.R.attr.progressBarStyleHorizontal);
            bar.setProgress(modelPercent);
            ui.gap(modelBox,12);
            ui.add(modelBox,bar,-1,10);
            ui.add(modelBox,ui.link("取消下载",()->{
                if(modelJob!=null)modelJob.cancel();
                modelJob=null;
                modelNote="已取消下载";
                showModel();
            }),-1,44);
            return;
        }
        if(!modelNote.isEmpty()){
            TextView note=ui.text(modelNote,14,DIM);
            ui.pad(note,5,8);
            ui.add(modelBox,note,-1,-2);
        }
        if(modelJob!=null)return;
        if(model==null){
            ui.add(modelBox,ui.link("重新检查模型",this::checkModel),-1,44);
        }else if(!current){
            String label=installed.isEmpty()?"下载并启用模型":"更新模型";
            TextView note=ui.text("离线优化整句选词  ·  "+model.version,13,DIM);
            ui.pad(note,5,10);
            ui.add(modelBox,note,-1,-2);
            ui.add(modelBox,ui.button(String.format(Locale.ROOT,"%s  ·  %.1f MiB",label,model.size/1048576d),
                    false,this::downloadModel),-1,48);
        }
    }

    private void modelError(ReleaseSource job,Exception e){
        ui.runOnUiThread(()->{
            if(modelJob!=job)return;
            modelJob=null;
            modelNote=e instanceof IOException&&e.getMessage()!=null?e.getMessage():"模型更新失败，请重试";
            showModel();
        });
    }

    private void downloadModel(){
        if(modelJob!=null||model==null)return;
        GrammarModel target=model;
        ReleaseSource job=modelJob=new ReleaseSource(ui,sources.current());
        modelPercent=0;
        modelNote="";
        showModel();
        worker.execute(()->{
            try{
                target.download(ui,job,value->ui.runOnUiThread(()->{
                    if(job!=modelJob)return;
                    modelPercent=value;
                    if(modelProgress!=null){
                        modelProgress.setProgress(value);
                        modelStatus.setText(value==100?"正在校验并加载…":"正在下载  "+value+"%");
                    }
                }));
                RimeEngine.modelInstalled(ui.getApplicationContext(),result->{
                    if(job!=modelJob)return;
                    modelJob=null;
                    modelNote=result;
                    showModel();
                    if(modelBox==null)ui.toast(result);
                });
            }catch(Exception e){modelError(job,e);}
        });
    }

    void destroy(){
        dismiss();
        if(modelJob!=null)modelJob.cancel();
        modelJob=null;
    }

    private void cancel() {
        if (active != null) active.cancel();
        active = null;
    }

    private void discard() {
        File old = ready;
        ready = null;
        if (old != null) worker.execute(old::delete);
    }

    void dismiss() {
        if (body == null) return;
        modelBox=null;
        modelStatus=null;
        modelProgress=null;
        cancel();
        discard();
        body = null;
        release = null;
        awaitingPermission = false;
    }

    private void header(String title, String icon, int color) {
        body.removeAllViews();
        LinearLayout row = ui.row();
        row.setBackground(ui.rounded(0xff333330, 15));
        ui.pad(row, 14, 12);
        ui.add(row, ui.badge(icon, color), 42, 42);
        ui.gap(row, 12);
        LinearLayout info = ui.col();
        ui.add(info, ui.heading(title, 17), -1, 26);
        String current = "当前版本 " + BuildConfig.VERSION_NAME;
        if (newer()) current += String.format(Locale.ROOT, "  ·  %.1f MB", release.size / 1048576.0);
        ui.add(info, ui.name(current, 13, DIM), -1, 23);
        ui.add(row, info, 0, -2, 1);
        ui.add(body, row, -1, -2);
    }

    private void note(String message, int color) {
        ui.gap(body, 12);
        TextView note = ui.text(message, 14, color);
        note.setLineSpacing(ui.dp(4), 1);
        ui.pad(note, 5, 0);
        ui.add(body, note, -1, -2);
    }

    private void action(String label, Runnable click) {
        ui.gap(body, 16);
        ui.add(body, ui.button(label, true, click), -1, 48);
    }

    private void retry() {
        ui.gap(body, 5);
        ui.add(body, ui.link("重新检查", this::check), -1, 44);
    }

    private boolean newer() {
        return release != null && release.code > BuildConfig.VERSION_CODE;
    }

    private void available(String message) {
        header("发现新版本 " + release.name, "update", GREEN);
        if (!release.notes.isEmpty()) note(release.notes, FG);
        if (!message.isEmpty()) note(message, YELLOW);
        if (connected) note("安装更新会断开正在使用的 SSH 连接，请先保存工作。", YELLOW);
        if (ready == null) {
            note("下载并校验后由系统确认安装。首次安装需允许 "+ui.getString(R.string.app_name)+" 安装应用。", DIM);
            action("下载并安装", this::download);
        } else action("安装更新", () -> requestInstall(true));
        retry();
    }

    private ProgressBar progress(boolean indeterminate) {
        ui.gap(body, 14);
        ProgressBar bar = new ProgressBar(ui, null, android.R.attr.progressBarStyleHorizontal);
        bar.setMax(100);
        bar.setIndeterminate(indeterminate);
        ui.add(body, bar, -1, 10);
        return bar;
    }

    private void check() {
        cancel();
        checkModel();
        discard();
        release = null;
        header("正在检查更新…", "update", YELLOW);
        progress(true);
        ui.add(body, ui.link("取消", ui::hideSheet), -1, 46);
        ReleaseSource job = active = new ReleaseSource(ui, sources.current());
        worker.execute(() -> {
            try {
                // Clean files orphaned by process termination, including the last successful upgrade.
                File[] old = new File(ui.getCacheDir(), "updates").listFiles();
                if (old != null) for (File f : old) {
                    if (f.getName().matches("relay-[0-9]+-[0-9]+\\.(apk|part)") &&
                            System.currentTimeMillis() - f.lastModified() > 86400000L) f.delete();
                }
                ReleaseSource.Release result = job.check();
                ui.runOnUiThread(() -> {
                    if (active != job) return;
                    active = null;
                    release = result;
                    if (newer()) available("");
                    else {
                        header("已是最新版本", "check", GREEN);
                        if (release.code == BuildConfig.VERSION_CODE && !release.notes.isEmpty()) {
                            note("本版更新", FG);
                            note(release.notes, DIM);
                        }
                        retry();
                    }
                });
            } catch (Exception e) { failed(job, e); }
        });
    }

    private void failed(ReleaseSource job, Exception e) {
        ui.runOnUiThread(() -> {
            if (active != job) return;
            active = null;
            discard();
            String msg = e instanceof IOException && e.getMessage() != null
                    ? e.getMessage() : "无法完成更新，请稍后重试";
            if (newer()) available(msg);
            else {
                header("检查更新失败", "update", RED);
                note(msg, DIM);
                action("重新检查", this::check);
            }
        });
    }

    private void download() {
        ReleaseSource.Release target = release;
        header("正在下载 " + target.name, "update", YELLOW);
        ProgressBar bar = progress(false);
        TextView status = ui.text("正在下载  0%", 14, DIM);
        ui.add(body, status, -1, 34);
        ui.add(body, ui.link("取消下载", () -> { cancel(); available("已取消下载"); }), -1, 46);
        ReleaseSource job = active = new ReleaseSource(ui, sources.current());
        worker.execute(() -> {
            try {
                File apk = job.download(target, value -> ui.runOnUiThread(() -> {
                    if (job != active) return;
                    bar.setProgress(value);
                    status.setText(value < 100 ? "正在下载  " + value + "%" : "正在校验安装包…");
                }));
                ui.runOnUiThread(() -> {
                    if (job != active) { apk.delete(); return; }
                    active = null;
                    ready = apk;
                    available("安装包已通过校验");
                    if (ui.hasWindowFocus()) requestInstall(false);
                });
            } catch (Exception e) { failed(job, e); }
        });
    }

    private void requestInstall(boolean recheck) {
        if (body == null || ready == null || active != null || awaitingPermission) return;
        if (!ui.getPackageManager().canRequestPackageInstalls()) {
            awaitingPermission = true;
            try {
                ui.startActivityForResult(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + ui.getPackageName())), INSTALL_PERMISSION);
            } catch (RuntimeException e) {
                awaitingPermission = false;
                available("请在系统设置中允许 "+ui.getString(R.string.app_name)+" 安装未知来源应用，再点安装更新。");
            }
        } else if (!recheck) {
            launchInstaller();
        } else {
            header("正在校验安装包…", "update", YELLOW);
            progress(true);
            File file = ready;
            ReleaseSource.Release target = release;
            ReleaseSource job = active = new ReleaseSource(ui, sources.current());
            worker.execute(() -> {
                try {
                    ReleaseSource.verify(ui, file, target);
                    ui.runOnUiThread(() -> {
                        if (active != job) return;
                        active = null;
                        launchInstaller();
                    });
                } catch (Exception e) { failed(job, e); }
            });
        }
    }

    void permissionResult() {
        if (!awaitingPermission || body == null) return;
        awaitingPermission = false;
        if (ui.getPackageManager().canRequestPackageInstalls()) requestInstall(true);
        else available("尚未获得安装权限，可点安装更新重试。");
    }

    private void launchInstaller() {
        available("安装包已通过校验");
        try {
            Uri apk = FileProvider.getUriForFile(ui, ui.getPackageName() + ".updates", ready);
            Intent install = new Intent(Intent.ACTION_VIEW)
                    .setDataAndType(apk, "application/vnd.android.package-archive")
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            ui.startActivity(install);
        } catch (RuntimeException e) {
            available("无法打开系统安装界面，请重试。");
        }
    }
}
