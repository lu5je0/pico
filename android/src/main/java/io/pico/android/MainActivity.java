package io.pico.android;

import android.content.ClipboardManager;
import android.app.*;
import android.content.*;
import android.content.pm.PackageManager;
import android.graphics.*;
import android.net.ConnectivityManager;
import android.net.Network;
import android.os.*;
import android.text.*;
import android.text.style.ForegroundColorSpan;
import android.view.*;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.IOException;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

public final class MainActivity extends Ui {
    private static final int REQUEST_TERMUX = 19;
    private static final int EXPORT_JSON = 801, IMPORT_JSON = 802;
    private static final String FONT_PREF="terminalFontSp";
    private enum Gap {
        SIDE("sideDp","终端左右边距",TerminalView.DEFAULT_SIDE_DP,TerminalView.MAX_SIDE_DP),
        TOP("terminalTopDp","终端上边距",TerminalView.DEFAULT_VERTICAL_DP,TerminalView.MAX_VERTICAL_DP),
        BOTTOM("terminalBottomDp","终端下边距",TerminalView.DEFAULT_VERTICAL_DP,TerminalView.MAX_VERTICAL_DP),
        KEYBOARD("keyboardGapDp","键盘底部安全区",KeyboardView.AUTO_GAP,KeyboardView.MAX_GAP_DP),
        LIFT("keyboardLiftDp","键盘上移",KeyboardView.DEFAULT_LIFT_DP,KeyboardView.MAX_LIFT_DP);
        final String key,title;
        final int initial,max;
        Gap(String key,String title,int initial,int max){this.key=key;this.title=title;this.initial=initial;this.max=max;}
    }
    private SharedPreferences settings;
    private KeyHaptics haptics;
    private Profiles profiles;
    private NativePrompts prompts;
    private SessionDirectory directory;
    private LinearLayout recoveryBody;
    private UpdatePanel updates;
    private TransferFiles files;
    private ScreenshotPaste screenshots;
    private final ExecutorService workers=Executors.newCachedThreadPool();
    private final ArrayList<JSONObject> servers=new ArrayList<>();
    private final ArrayList<Tab> openTabs=new ArrayList<>();
    private Tab currentTab;
    private String page="home";
    private boolean picking,foreground,search;
    private ConnectivityManager connectivity;
    private boolean offline,started;
    private final Runnable checkSessions=()->querySessions(true);
    private final ConnectivityManager.NetworkCallback networks=new ConnectivityManager.NetworkCallback(){
        private Network current;
        @Override public void onAvailable(Network network){
            if(destroyed)return;
            boolean changed=offline||current!=null&&!network.equals(current);
            current=network;
            offline=false;
            if(!changed)return;
            checkSoon();
            if(currentTab!=null){
                currentTab.retry.available(SystemClock.elapsedRealtime());
                currentTab.resumeRetry();
            }
            if(page.equals("term"))status();
        }
        @Override public void onLost(Network network){
            if(destroyed||!network.equals(current))return;
            current=null;
            offline=true;
            if(page.equals("term"))status();
        }
    };
    @Override public void onWindowFocusChanged(boolean focused){
        super.onWindowFocusChanged(focused);
        if(focused&&currentTab!=null)currentTab.resumeRetry();
    }
    private volatile boolean destroyed;
    private TextView message,zoomLabel;
    private Runnable arrangeTabs;
    private KeyboardView keyboard;
    private Tab systemInput;
    private boolean imeShown;
    private LinearLayout zoomBox;
    private ScrollView list;
    private String query="";
    @Override public void onCreate(Bundle b){
        super.onCreate(b);
        settings=getPreferences(MODE_PRIVATE);
        settings.edit().remove("hideStatus").remove("relay.creators").apply();
        haptics=new KeyHaptics(this,settings);
        profiles=new Profiles(this);
        prompts=new NativePrompts(this,profiles);
        directory=new SessionDirectory(this,profiles,prompts,this::sessionsChanged);
        updates=new UpdatePanel(this,workers);
        files=new TransferFiles(this);
        screenshots=new ScreenshotPaste(this,workers,settings);
        refresh();
        restoreTabs();
        home(false);
        try{
            connectivity=getSystemService(ConnectivityManager.class);
            connectivity.registerDefaultNetworkCallback(networks,new Handler(Looper.getMainLooper()));
        }catch(RuntimeException ignored){connectivity=null;} // Timers still work without callbacks.
    }
    @Override protected void onStart(){
        super.onStart();
        started=true;
        for(Tab tab:openTabs)if(tab.suspended)tab.verified=false;
        querySessions(false);
    }
    @Override protected void onResume(){
        super.onResume();
        // Android may have granted or revoked the Termux permission in Settings.
        if(page.equals("home")&&list!=null)showList();
    }
    @Override protected void onStop(){
        started=false;
        root.removeCallbacks(checkSessions);
        directory.clear();
        if(recoveryBody!=null)recoveryBody.removeAllViews();
        super.onStop();
    }
    // Store session handles, never terminal bytes, input, passwords, or private keys.
    private void rememberTabs(){
        JSONArray saved=new JSONArray();
        // Unsaved jumps must be rediscovered, never restored as the gateway shell.
        for(Tab t:openTabs)if(t.resumable&&!t.remoteOnly&&t.remoteJump==null&&!t.closed){
            JSONArray item=new JSONArray().put(id(t.host)).put(t.sessionKey).put(t.routeKey);
            if(t.split!=null){
                Split g=t.split;
                item.put(g.id).put(g.tree.paths.optString(g.tree.panes.indexOf(t))).put(g.focus==t);
            }
            saved.put(item);
        }
        settings.edit().putString("relay.tabs",saved.toString())
                .putString("relay.last",currentTab==null?"":currentTab.sessionKey).apply();
    }
    private void restoreTabs(){
        String last=settings.getString("relay.last","");
        try{
            JSONArray saved=new JSONArray(settings.getString("relay.tabs","[]"));
            JSONArray records=new JSONArray();
            HashSet<String> seen=new HashSet<>();
            for(int i=0;i<saved.length();i++){
                JSONArray item=saved.getJSONArray(i);
                JSONObject host=find(item.getInt(0));
                String key=item.getString(1);
                // Disabling persistence for new connections must not discard old handles.
                if(host==null||owner(host)==null||!key.matches("[0-9a-f]{32}"))continue;
                // Previously detached records must not reappear as open tabs.
                if(item.optBoolean(6)||!RelaySessions.route(host,owner(host)).equals(item.optString(2)))continue;
                if(!seen.add(RelaySessions.endpoint(owner(host))+key))continue;
                Tab t=new Tab(host,key);
                t.wantsPersistence=t.resumable=t.suspended=t.ended=true;
                t.sessionChanged=System.nanoTime();
                t.reason="点按恢复持久化会话";
                openTabs.add(t);
                String group=item.optString(3);
                records.put(new JSONArray().put(RelaySessions.endpoint(t.firstHop)).put(key)
                    .put(group.matches("[0-9a-f]{32}")?group:"").put(item.optString(4)).put(item.optBoolean(5)).put(false));
                if(last.equals(key))currentTab=t;
            }
            for(JSONObject bucket:PaneTree.groups(records)){
                JSONArray refs=bucket.getJSONArray("members");
                if(refs.length()<2)continue;
                ArrayList<Tab> tabs=new ArrayList<>();
                JSONArray paths=new JSONArray();
                for(int i=0;i<refs.length();i++){
                    int index=refs.getInt(i);
                    tabs.add(openTabs.get(index));paths.put(records.getJSONArray(index).getString(3));
                }
                new Split(records.getJSONArray(refs.getInt(0)).getString(2),PaneTree.restore(tabs,paths),
                        tabs.get(bucket.getInt("focus")));
            }
            if(currentTab==null&&!openTabs.isEmpty()){
                Tab t=openTabs.get(0);
                currentTab=t.split==null?t:t.split.focus;
            }
        }catch(org.json.JSONException invalid){toast("无法还原本机保存的分屏记录");}
    }
    private void askNotifications(){
        if(Build.VERSION.SDK_INT>=33 && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)!=PackageManager.PERMISSION_GRANTED
                && !getPreferences(MODE_PRIVATE).getBoolean("notificationAsked",false)){
            getPreferences(MODE_PRIVATE).edit().putBoolean("notificationAsked",true).apply();
            requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS},17);
        }
    }
    private void refresh(){
        try{
            JSONArray a=profiles.list();servers.clear();
            for(int i=0;i<a.length();i++)servers.add(a.getJSONObject(i));
        }catch(Exception e){toast("读取服务器列表失败");}
    }
    private JSONObject find(int id){for(JSONObject h:servers)if(h.optInt("id")==id)return h;return null;}
    private JSONObject owner(JSONObject host){return host.optInt("jump")==0?host:find(host.optInt("jump"));}
    private int id(JSONObject h){return h.optInt("id");}
    private String name(JSONObject h){return h.optString("name");}
    private String userHost(JSONObject h){
        return h.optString("user")+"@"+h.optString("host")+(h.optInt("port")==22?"":":"+h.optInt("port"));
    }
    private String path(JSONObject h){
        JSONObject j=find(h.optInt("jump"));
        return j==null?"直连":"经 "+name(j);
    }
    private boolean gateway(int id){for(JSONObject h:servers)if(h.optInt("jump")==id)return true;return false;}
    private boolean used(int id){
        for(Tab t:openTabs)if(id(t.host)==id||t.host.optInt("jump")==id)return true;
        return false;
    }
    private void hideIme(){getSystemService(InputMethodManager.class).hideSoftInputFromWindow(root.getWindowToken(),0);}
    private LinearLayout page(String s){
        if(systemInput!=null)leaveSystemInput();
        arrangeTabs=null;
        for(Tab tab:openTabs)tab.title=null;
        hideIme();hideSheet();root.removeCallbacks(hideZoom);root.removeAllViews();message=null;keyboard=null;zoomBox=null;zoomLabel=null;
        statusArea(s.equals("term"));
        LinearLayout p=col();root.addView(p,new FrameLayout.LayoutParams(-1,-1));
        if(!s.equals(page))enter(p,8,160);
        page=s;return p;
    }
    private void home(boolean pick){
        refresh();picking=pick;search=false;query="";
        LinearLayout screen=page("home"),bar=row();
        pad(bar,16,0);add(screen,bar,-1,68);
        if(pick)add(bar,icon("back","返回",FG,this::terminal),40,46);else gap(bar,6);
        fill(bar,heading(pick?"新建标签页":"服务器",pick?22:27));
        if(!pick)add(bar,icon("restore","恢复会话",FG,this::showRecovery),42,46);
        add(bar,icon("search","搜索服务器",FG,()->{
            bar.removeAllViews();search=true;
            EditText e=input("","搜索名称、主机或用户名");fill(bar,e);
            add(bar,link("取消",()->home(pick)),62,48);
            e.addTextChangedListener(new TextWatcher(){
                public void beforeTextChanged(CharSequence t,int b,int c,int d){}
                public void onTextChanged(CharSequence t,int b,int c,int d){query=t.toString().toLowerCase(Locale.ROOT);showList();}
                public void afterTextChanged(Editable t){}
            });
            e.requestFocus();e.post(()->getSystemService(InputMethodManager.class).showSoftInput(e,InputMethodManager.SHOW_IMPLICIT));showList();
        }),46,46);
        if(!pick)add(bar,icon("more","更多",FG,this::more),42,46);
        add(bar,icon("plus","添加服务器",FG,()->editor(null)),44,46);
        list=new ScrollView(this);fill(screen,list);showList();
    }
    private void more(){
        sheet("更多",false);
        choice("term",BLUE,"本机 · Termux","使用手机上的 Termux 环境",this::openTermux);
        choice("update",GREEN,"检查更新","当前版本 "+BuildConfig.VERSION_NAME,()->updates.open(foreground));
        choice("key",YELLOW,"键盘与手势",null,this::keyboardHelp);
        choice("backup",BLUE,"导入与导出","JSON 备份与迁移",this::backupMenu);
    }
    private void backupMenu(){
        sheet("导入与导出",false,this::more);
        choice("import",GREEN,"导入 JSON","从 pico 备份恢复服务器和设置",this::importBackup);
        choice("export",BLUE,"导出 JSON","服务器、登录凭据、会话记录与设置",this::exportBackup);
    }
    private void importBackup(){
        if(!servers.isEmpty()||!openTabs.isEmpty()){
            toast("仅空列表且没有打开的标签时可导入，现有数据已保留");return;
        }
        confirm("从备份迁移？","只选择你自己导出的文件。导入后将信任其中的主机指纹，使用文件内的登录凭据和更新源。万象模型需要重新下载。",
                "选择备份",()->{
            try{
                startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE).setType("application/json"),IMPORT_JSON);
            }catch(ActivityNotFoundException unavailable){toast("未找到系统文件选择器");}
        });
    }
    private void readBackup(android.net.Uri uri){
        if(!"content".equals(uri.getScheme()))return;
        workers.execute(()->{
            try{
                JSONObject backup;
                try(java.io.InputStream input=getContentResolver().openInputStream(uri);
                    java.io.ByteArrayOutputStream bytes=new java.io.ByteArrayOutputStream()){
                    byte[] chunk=new byte[16384];
                    for(int n;(n=input.read(chunk))!=-1;){
                        if(bytes.size()+n>16*1024*1024)throw new IOException();
                        bytes.write(chunk,0,n);
                    }
                    backup=new JSONObject(bytes.toString("UTF-8"));
                }
                if(!"pico".equals(backup.getString("format"))||backup.getInt("version")!=1)
                    throw new IOException();
                JSONObject pref=backup.getJSONObject("settings");
                SharedPreferences.Editor editor=settings.edit();
                for(Gap gap:Gap.values())if(pref.has(gap.key)){
                    int value=pref.getInt(gap.key);
                    if(value<Math.min(gap.initial,0)||value>gap.max)throw new IOException();
                    editor.putInt(gap.key,value);
                }
                if(pref.has(FONT_PREF))editor.putInt(FONT_PREF,pref.getInt(FONT_PREF));
                for(String key:new String[]{"keyboardFeel","relay.tabs","relay.last"})
                    if(pref.has(key))editor.putString(key,pref.getString(key));
                String url=backup.getJSONObject("updates").optString("directory","");
                if(!url.isEmpty())url=UpdateFeed.transfer(url).directory();
                profiles.restore(backup);
                editor.apply();
                getSharedPreferences("update_sources",MODE_PRIVATE).edit().putString("directory",url).apply();
                runOnUiThread(()->{if(!destroyed){toast("迁移完成，登录凭据已重新加密");recreate();}});
            }catch(Exception error){
                runOnUiThread(()->{if(!destroyed)toast("无法导入，请使用完整的 pico 备份并确认服务器列表为空");});
            }
        });
    }
    private void exportBackup(){
        confirm("导出完整备份？","文件包含明文密码、私钥、私钥口令和会话记录。拿到文件的人可能登录你的服务器。请保存在安全位置，迁移后妥善保管或删除。",
                "选择保存位置",()->{
            try{
                startActivityForResult(new Intent(Intent.ACTION_CREATE_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE).setType("application/json")
                        .putExtra(Intent.EXTRA_TITLE,"pico-"+java.time.LocalDate.now()+".json"),EXPORT_JSON);
            }catch(ActivityNotFoundException unavailable){toast("未找到系统文件选择器");}
        });
    }
    private void writeBackup(android.net.Uri uri){
        if(!"content".equals(uri.getScheme())){toast("请选择可写入的文档");return;}
        workers.execute(()->{
            String message;
            try{
                JSONObject backup=profiles.backup().put("format","pico").put("version",1)
                        .put("createdAt",java.time.Instant.now().toString())
                        .put("settings",new JSONObject(settings.getAll()))
                        .put("updates",new JSONObject(getSharedPreferences("update_sources",MODE_PRIVATE).getAll()))
                        .put("grammar",new JSONObject(GrammarModel.prefs(this).getAll()));
                String json=backup.toString(2);
                try(java.io.OutputStream stream=getContentResolver().openOutputStream(uri,"wt")){
                    if(stream==null)throw new IOException();
                    try(java.io.Writer writer=new java.io.OutputStreamWriter(stream,java.nio.charset.StandardCharsets.UTF_8)){
                        writer.write(json);
                    }
                }
                message="已导出 "+backup.getJSONArray("servers").length()+" 台服务器及设置";
            }catch(Exception failure){message="导出失败，请检查凭据和存储位置并删除不完整文件";}
            final String result=message;
            runOnUiThread(()->{if(!destroyed)toast(result);});
        });
    }
    private void openTermux(){
        if(!TermuxLauncher.installed(this)){
            new AlertDialog.Builder(this).setTitle("未找到 Termux")
                    .setMessage("请先安装支持 RUN_COMMAND 的 Termux，打开一次完成初始化，再回到 pico。")
                    .setPositiveButton("知道了",null).show();
            return;
        }
        if(checkSelfPermission(TermuxLauncher.PERMISSION)!=PackageManager.PERMISSION_GRANTED){
            confirm("使用本机 Termux？",
                    "pico 会在 Termux 中运行交互式 Shell，可访问该环境的文件和命令。\n\n先在 Termux 的 ~/.termux/termux.properties 设置\n\nallow-external-apps = true\n\n再运行 termux-reload-settings。只给信任的应用授予命令权限。",
                    "申请权限",()->requestPermissions(new String[]{TermuxLauncher.PERMISSION},REQUEST_TERMUX));
            return;
        }
        picking=false;
        Tab tab=new Tab();
        openTabs.add(tab);currentTab=tab;terminal();tab.start();
    }
    @Override public void onRequestPermissionsResult(int request,String[] permissions,int[] results){
        super.onRequestPermissionsResult(request,permissions,results);
        if(destroyed||screenshots.permissionResult(request)||request!=REQUEST_TERMUX)return;
        if(results.length>0&&results[0]==PackageManager.PERMISSION_GRANTED)openTermux();
        else confirm("未获得命令权限","可在 pico 的「权限 → 其他权限」中允许在 Termux 环境中运行命令。",
                "应用设置",()->startActivity(new Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        android.net.Uri.parse("package:"+getPackageName()))));
    }
    private void checkSoon(){
        if(!started||destroyed)return;
        root.removeCallbacks(checkSessions);
        root.postDelayed(checkSessions,350);
    }
    private void querySessions(){querySessions(false);}
    private void querySessions(boolean background){
        root.removeCallbacks(checkSessions);
        if(!started||destroyed)return;
        if(!background)directory.clear();
        HashSet<String> pending=new HashSet<>();
        for(Tab tab:openTabs)if(tab.needsCheck()&&(!background||tab.ended))
            pending.add(RelaySessions.endpoint(tab.firstHop));
        boolean menu=recoveryBody!=null;
        if(!menu&&pending.isEmpty()){directory.clear();return;}
        // Check all restored or active handles on foreground entry. A network
        // change rechecks disconnected tabs only. No per-tab SSH polling.
        HashSet<String> seen=new HashSet<>();
        for(Tab tab:openTabs){
            if(!tab.connected||tab.closed||tab.link==null)continue;
            String endpoint=RelaySessions.endpoint(tab.firstHop);
            if((menu||pending.contains(endpoint))&&seen.add(endpoint))
                directory.request(tab.firstHop,tab.link,background);
        }
        for(JSONObject host:servers){
            String endpoint=RelaySessions.endpoint(host);
            if((menu||pending.contains(endpoint))&&prompts.canInspect(host)&&seen.add(endpoint))
                directory.request(host,null,background);
        }
        if(!background)drawRecovery();
        if(menu&&!seen.isEmpty())root.postDelayed(checkSessions,12000);
    }
    private void sessionsChanged(){
        if(!started||destroyed)return;
        for(Tab tab:new ArrayList<>(openTabs)){
            if(!tab.needsCheck()||!openTabs.contains(tab))continue;
            SessionDirectory.Listing list=directory.get(tab.firstHop);
            // Only a complete response newer than the last state transition counts.
            if(list==null||list.busy||list.sessions==null||list.started<tab.sessionChanged)continue;
            RelaySessions.Entry row=list.sessions.find(tab.sessionKey);
            if(row==null||!tab.matches(row)){
                removeTab(tab,true);
            }else if(tab.suspended&&tab.link==null){
                tab.verified=true;
            }
        }
        if(page.equals("home")&&list!=null&&recoveryBody==null)showList();
        drawRecovery();
    }
    private void showRecovery(){
        refresh();
        sheet("恢复会话",page.equals("term"));
        LinearLayout line=row();
        fill(line,text("加入后，所有设备共享画面和输入。",13,DIM));
        add(line,link("刷新",this::querySessions),58,-1);
        add(sheetBody,line,-1,44);
        recoveryBody=col();add(sheetBody,recoveryBody,-1,-2);
        querySessions();
    }
    private Tab localSession(JSONObject firstHop,String key,RelaySessions.Entry remote){
        String endpoint=RelaySessions.endpoint(firstHop);
        for(Tab t:openTabs)if(t.recoverable()&&t.sessionKey.equals(key)
                &&endpoint.equals(RelaySessions.endpoint(t.firstHop))&&t.matches(remote))return t;
        return null;
    }
    private void recover(JSONObject host,RelaySessions.Entry remote,RelaySessions.RemoteJump jump){
        JSONObject first=owner(host);
        if(first==null){toast("找不到跳板机");return;}
        String key=remote.id;
        Tab tab=localSession(first,key,remote);
        if(tab!=null){
            if(tab.ending){toast("会话正在结束");return;}
            if(tab.split!=null&&tab.suspended)tab.split.remove(tab);
            currentTab=tab;picking=false;terminal();
            if(tab.ended&&tab.resumable)tab.start();
            return;
        }
        if(jump==null?!remote.matches(host,first):!jump.matches(host,remote)){
            toast("会话已变化，请刷新列表");return;
        }
        if(remote.clients>=16){toast("此会话的连接数已达上限");return;}
        tab=new Tab(host,key,jump);
        tab.remoteOnly=tab.suspended=tab.resumable=tab.ended=true;
        openTabs.add(tab);currentTab=tab;picking=false;terminal();
    }
    private void sessionRow(LinearLayout group,JSONObject host,Tab tab,RelaySessions.Entry remote){
        String key=remote.id;
        RelaySessions.RemoteJump jump=tab!=null?tab.remoteJump:
                host.optInt("jump")==0&&remote.port!=0?new RelaySessions.RemoteJump(host,remote):null;
        boolean here=tab!=null&&!tab.ended;
        boolean join=!here&&remote.clients>0;
        String title=jump==null?name(host):jump.selected.host;
        String address=jump==null?userHost(host):jump.selected.destination();
        JSONObject via=jump==null?find(host.optInt("jump")):host;
        int color=here?GREEN:join?YELLOW:BLUE;
        String state=here?(tab.connected?"本机已打开":"正在连接"):join?"可加入":"已断开 · 可恢复";
        String creator=remote.creator;
        String detail=remote.cols+" × "+remote.rows+"   ·   "+remote.clients+" 台设备连接   ·   "+sessionAge(remote.activity);
        if(group.getChildCount()!=0)gap(group,10);
        LinearLayout item=card();pad(item,15,12);
        item.setBackground(rounded(0xff363634,16));
        LinearLayout header=row();
        add(header,icon("server",null,BLUE,null),25,28);gap(header,6);
        fill(header,heading(title,18));gap(header,8);
        TextView route=name(via==null?"直连":"经 "+name(via)+" 中转",12,via==null?GREEN:YELLOW);
        route.setMaxWidth(dp(148));pad(route,9,0);
        route.setBackground(rounded(via==null?0xff344436:0xff49422e,8));
        add(header,route,-2,24);add(item,header,-1,30);
        add(item,code(address,13,DIM),-1,24);gap(item,7);
        line(item,0);gap(item,7);
        LinearLayout info=row();
        fill(info,name(creator.isEmpty()?"发起设备未记录":creator+" 发起",15,creator.isEmpty()?DIM:FG));
        gap(info,8);add(info,name(state,13,color),-2,25);
        add(info,icon("chev",null,color,null),18,22);
        add(item,info,-1,27);
        LinearLayout stats=row();
        add(stats,code(key.substring(0,8),12,BLUE),-2,22);gap(stats,10);
        add(stats,text(detail,12,DIM),0,-2,1);add(item,stats,-1,-2);
        action(item,()->recover(host,remote,jump));
        add(group,item,-1,-2);
    }
    private String sessionAge(long activity) {
        long age=Math.max(0,System.currentTimeMillis()/1000-activity);
        return age<60?"刚刚":age<3600?age/60+" 分钟前":
            age<86400?age/3600+" 小时前":age/86400+" 天前";
    }
    private String expandedGroup;
    private final class Recovery {
        final JSONObject host;
        final Tab tab;
        final RelaySessions.Entry remote;
        final RelaySessions.RemoteJump jump;
        final String label;
        Recovery(JSONObject h,Tab t,RelaySessions.Entry r){
            host=h;tab=t;remote=r;
            jump=t!=null?t.remoteJump:h.optInt("jump")==0&&r.port!=0?new RelaySessions.RemoteJump(h,r):null;
            label=jump==null?name(h):jump.selected.host;
        }
    }
    private void recoverGroup(ArrayList<Recovery> members,int focused){
        // Check all routes before touching the tab list. Never turn a changed
        // route into a new login as part of a restore.
        HashSet<Tab> existing=new HashSet<>();
        for(Recovery m:members)if(m.tab!=null)existing.add(m.tab);
        for(Recovery m:members){
            JSONObject first=owner(m.host);
            if(first==null||(m.remote.clients>=16&&(m.tab==null||m.tab.ended))||
               (m.jump==null?!m.remote.matches(m.host,first):!m.jump.matches(m.host,m.remote))||
               m.tab!=localSession(first,m.remote.id,m.remote)||
               (m.tab!=null&&(m.tab.ending||!m.tab.configuredAs(m.host)||
                   m.tab.split!=null&&!existing.containsAll(m.tab.split.tree.panes)))){
                toast("会话已变化或连接数已满，请刷新");return;
            }
        }
        ArrayList<Tab> group=new ArrayList<>();
        JSONArray paths=new JSONArray();
        for(Recovery m:members){
            Tab t=m.tab;
            if(t==null){
                t=new Tab(m.host,m.remote.id,m.jump);
                t.remoteOnly=t.suspended=t.resumable=t.ended=true;
            }
            group.add(t);paths.put(m.remote.path);
        }
        try{
            PaneTree<Tab> tree=PaneTree.restore(group,paths);
            new Split(members.get(0).remote.group,tree,group.get(focused));
        }catch(org.json.JSONException e){
            for(Tab t:group)if(!openTabs.contains(t))t.close();
            toast("分屏布局记录不一致，请刷新或单独恢复");return;
        }
        openTabs.removeAll(group);openTabs.addAll(group);
        currentTab=group.get(focused);
        picking=false;
        terminal();
        for(Tab t:group)if(t.ended&&!t.suspended)t.start();
    }
    private void groupRow(String key,ArrayList<Recovery> group,int focus){
        Recovery first=group.get(0);
        String title=first.label;
        boolean online=false;
        for(Recovery m:group){
            if(!m.label.equals(first.label))title=first.label+" 等";
            online|=m.remote.clients>0;
        }
        JSONObject via=first.jump!=null?first.host:find(first.host.optInt("jump"));
        String route=via==null?"直连":"经 "+name(via);
        boolean expanded=key.equals(expandedGroup);
        LinearLayout item=card();pad(item,12,8);item.setBackground(rounded(0xff363634,16));
        LinearLayout header=row();
        add(header,icon("split",null,BLUE,null),24,32);gap(header,8);
        LinearLayout main=col();
        add(main,heading(title,17),-1,25);
        add(main,name(route+"  ·  "+group.size()+" 个分屏",13,DIM),-1,22);
        fill(header,main);
        add(header,link("恢复整组",()->recoverGroup(group,focus)),86,48);
        View arrow=icon("chev",expanded?"收起":"展开分屏",FG,null);
        if(expanded)arrow.setRotation(90);
        add(header,arrow,26,32);
        action(header,()->{expandedGroup=expanded?null:key;drawRecovery();});
        add(item,header,-1,55);
        String by=first.remote.creator;
        add(item,name((by.isEmpty()?"发起设备未记录":by+" 发起")+"   ·   "+(online?"有设备在线":"已断开"),13,DIM),-1,24);
        if(expanded)for(Recovery m:group){
            if(m.tab!=null&&!m.tab.ended)continue;
            line(item,0);
            RelaySessions.Entry r=m.remote;
            LinearLayout child=row(),info=col();
            add(info,name(r.position()+"  ·  "+m.label+(r.focus?"   上次焦点":""),14,FG),-1,23);
            add(info,name(r.id.substring(0,8)+"   ·   "+r.cols+" × "+r.rows+"   ·   "+r.clients+" 台在线",12,DIM),-1,21);
            String address=m.jump==null?userHost(m.host):m.jump.selected.destination();
            add(info,name(address+"   ·   "+sessionAge(r.activity),12,DIM),-1,21);
            fill(child,info);
            add(child,name(r.clients>0?"加入":"恢复",14,YELLOW),-2,42);
            action(child,()->recover(m.host,r,m.jump));add(item,child,-1,76);
        }
        add(recoveryBody,item,-1,-2);
    }
    private final class Candidates {
        final JSONArray rows=new JSONArray();
        final ArrayList<Recovery> handles=new ArrayList<>();
        void add(String endpoint,JSONObject host,Tab tab,RelaySessions.Entry r){
            handles.add(new Recovery(host,tab,r));
            rows.put(new JSONArray().put(endpoint).put(r.id).put(r.group)
                    .put(r.path).put(r.focus).put(tab!=null&&!tab.ended));
        }
        void render() throws org.json.JSONException {
            for(JSONObject group:PaneTree.groups(rows)){
                JSONArray refs=group.getJSONArray("members");
                ArrayList<Recovery> members=new ArrayList<>();
                for(int j=0;j<refs.length();j++)members.add(handles.get(refs.getInt(j)));
                Recovery m=members.get(0);
                if(members.size()==1)sessionRow(recoveryBody,m.host,m.tab,m.remote);
                else{
                    if(recoveryBody.getChildCount()>0)gap(recoveryBody,10);
                    groupRow(rows.getJSONArray(refs.getInt(0)).getString(0)+"#"+m.remote.group,members,group.getInt("focus"));
                }
            }
        }
    }
    private void drawRecovery(){
        if(destroyed||recoveryBody==null)return;
        recoveryBody.removeAllViews();
        HashSet<String> shown=new HashSet<>(),owners=new HashSet<>();
        LinearLayout notes=col();
        Candidates groups=new Candidates();
        int running=0,waiting=0;
        for(JSONObject host:servers){
            JSONObject first=owner(host);
            if(first==null)continue;
            String endpoint=RelaySessions.endpoint(first);
            SessionDirectory.Listing listing=directory.get(first);
            if(owners.add(endpoint)){
                if(listing==null)waiting++;
                else if(listing.busy)running++;
                else if(listing.note!=null)add(notes,name(name(first)+"  ·  "+listing.note,13,DIM),-1,26);
            }
            // Only remote rows are candidates. Live tabs decorate matching rows
            // and let us focus an existing pane without opening another channel.
            if(listing==null||listing.sessions==null)continue;
            for(RelaySessions.Entry entry:listing.sessions.items){
                if(!entry.matches(host,first))continue;
                Tab tab=localSession(first,entry.id,entry);
                if(tab!=null&&id(tab.host)!=id(host))continue;
                if(shown.add(endpoint+entry.id))groups.add(endpoint,host,tab,entry);
            }
        }
        // Give saved target profiles and open tabs priority regardless of
        // profile ordering. Remaining jumps belong under their gateway.
        for(JSONObject first:servers){
            if(first.optInt("jump")!=0)continue;
            SessionDirectory.Listing listing=directory.get(first);
            if(listing==null||listing.sessions==null)continue;
            String endpoint=RelaySessions.endpoint(first);
            for(RelaySessions.Entry entry:listing.sessions.items){
                if(entry.port!=0&&shown.add(endpoint+entry.id))
                    groups.add(endpoint,first,localSession(first,entry.id,entry),entry);
            }
        }
        try{groups.render();}
        catch(org.json.JSONException e){add(recoveryBody,text("无法读取分屏记录",14,RED),-1,40);}
        if(recoveryBody.getChildCount()==0){
            String hint=running>0?"正在查询远端会话…":servers.isEmpty()?"请先保存服务器":"暂无可恢复的会话";
            TextView empty=text(hint,15,FG);empty.setGravity(Gravity.CENTER);
            add(recoveryBody,empty,-1,70);
        }else if(running>0)add(recoveryBody,text("正在查询 "+running+" 台主机…",13,DIM),-1,34);
        if(waiting>0)add(notes,text("未保存凭据或尚未信任的主机将在登录后查询。",13,DIM),-1,-2);
        if(notes.getChildCount()>0){gap(recoveryBody,10);add(recoveryBody,notes,-1,-2);}
        gap(recoveryBody,8);
    }
    private void showList(){
        if(!page.equals("home"))return;
        list.removeAllViews();
        LinearLayout body=col();pad(body,18,8);
        list.addView(body,new ScrollView.LayoutParams(-1,-2));
        // This is a virtual row, never an SSH profile or a possible jump host.
        boolean enabled=checkSelfPermission(TermuxLauncher.PERMISSION)==PackageManager.PERMISSION_GRANTED;
        boolean showTermux=(enabled||picking)&&"termux 本机终端 本地终端 local".contains(query.trim())
                &&TermuxLauncher.installed(this);
        Tab t=currentTab;
        if(!search&&!picking&&t!=null){
            FrameLayout card=new FrameLayout(this);
            card.setBackground(rounded(0xff30302b,21));card.setClipToOutline(true);
            card.addView(new Waves(),new FrameLayout.LayoutParams(-1,-1));
            LinearLayout summary=col();pad(summary,18,15);
            add(summary,text("●  "+t.state(),13,t.color()),-1,36);gap(summary,16);
            add(summary,code(t.label(),25,FG),-1,38);
            String count=t.split!=null?t.split.tree.panes.size()+" 个分屏":t.suspended?(t.verified?"点按恢复":"点按核对并恢复"):tabCount()+" 个标签页";
            add(summary,name(t.pathLabel()+"  ·  "+count,13,FG),-1,23);
            card.setContentDescription("继续会话，"+t.label()+"，"+t.state()+"，"+t.pathLabel()+"，"+count);
            card.addView(summary);action(card,this::terminal);add(body,card,-1,148);
        }
        ArrayList<JSONObject> shown=new ArrayList<>();
        for(JSONObject h:servers)if((name(h)+" "+userHost(h)).toLowerCase(Locale.ROOT).contains(query))shown.add(h);
        if(shown.isEmpty()&&!showTermux){
            gap(body,22);
            add(body,text(search?"没有匹配的服务器":"点右上角的加号添加服务器。保存后，点名称就能连接。",14,DIM),-1,-2);
            return;
        }
        label(body,(picking?"选择服务器":"已保存的服务器")+"   "+(shown.size()+(showTermux?1:0)));
        LinearLayout rows=card();add(body,rows,-1,-2);
        if(showTermux)addTermuxRow(rows);
        for(JSONObject h:shown){
            if(rows.getChildCount()!=0)line(rows,68);
            LinearLayout line=row();gap(line,14);
            boolean jump=gateway(id(h));
            add(line,badge(jump?"jump":h.optInt("jump")!=0?"server":"term",jump?GREEN:h.optInt("jump")!=0?BLUE:YELLOW),40,40);
            gap(line,12);LinearLayout title=col();title.setGravity(Gravity.CENTER_VERTICAL);
            add(title,code(name(h),16,FG),-1,26);
            add(title,code(userHost(h),12,DIM),-1,21);fill(line,title);
            JSONObject via=find(h.optInt("jump"));
            if(via!=null&&getResources().getConfiguration().screenWidthDp>=370){
                TextView name=code("↪ "+name(via),12,BLUE);name.setMaxWidth(dp(89));add(line,name,-2,39);
            }
            action(line,()->connect(h,picking));
            add(line,icon("more","管理 "+name(h),DIM,()->editMenu(h)),45,-1);
            add(rows,line,-1,78);
        }
    }
    private void addTermuxRow(LinearLayout rows){
        int active=0;
        for(Tab tab:openTabs)if(tab.local&&tab.connected&&!tab.closed)active++;
        LinearLayout line=row();gap(line,14);
        add(line,badge("term",BLUE),40,40);gap(line,12);
        LinearLayout title=col();title.setGravity(Gravity.CENTER_VERTICAL);
        add(title,code("Termux",16,FG),-1,26);
        String subtitle=picking?"新建本机终端":active==0?"本机终端":"本机  ·  "+active+" 个标签页";
        add(title,text(subtitle,13,active>0?BLUE:DIM),-1,21);
        fill(line,title);
        action(line,()->{if(picking)openTermux();else connectTermux();});
        add(line,icon("more","管理 Termux",DIM,this::termuxMenu),45,-1);
        add(rows,line,-1,78);
    }
    private void connectTermux(){
        Tab match=null;
        for(Tab t:openTabs)if(t.local&&!t.closed){
            if(match==null||(!match.connected&&t.connected)||(t==currentTab&&t.connected))match=t;
        }
        if(match==null){openTermux();return;}
        picking=false;
        currentTab=match;terminal();
        if(match.ended)match.start();
    }
    private void termuxMenu(){
        sheet("Termux",false);
        choice("term",YELLOW,"连接","本机终端",this::connectTermux);
        choice("plus",GREEN,"在新标签页中连接",null,this::openTermux);
        choice("key",BLUE,"使用说明",null,this::termuxHelp);
    }
    private void termuxHelp(){
        new AlertDialog.Builder(this).setTitle("Termux 本机终端")
                .setMessage("由 Termux 在后台运行。关闭此标签将结束 Shell。\n\n如果启动失败，请确认已授予 pico 命令权限，在 ~/.termux/termux.properties 中设置 allow-external-apps = true，并运行 termux-reload-settings。")
                .setPositiveButton("知道了",null).show();
    }
    private void editMenu(JSONObject h){
        sheet(name(h),false);
        choice("term",YELLOW,"连接",userHost(h),()->connect(h,picking));
        choice("plus",GREEN,"在新标签页中连接",null,()->connect(h,true));
        persistenceChoice(h);
        installChoice(h);
        choice("server",BLUE,"编辑服务器",used(id(h))?"下次连接生效，当前会话不变":path(h),()->editor(h));
        choice("copy",GREEN,"复制服务器","复制连接配置，单独保存凭据",()->editor(h,true));
        choice("term",DIM,"复制地址",userHost(h),()->{
            getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText(name(h),userHost(h)));
            if(Build.VERSION.SDK_INT<33)toast("已复制地址");
        });
        if(h.optBoolean("saved"))choice("key",DIM,"清除已保存的凭据",null,()->
            confirm("清除登录凭据","下一次连接时将重新要求登录。","清除",()->{
                profiles.forget(id(h));directory.invalidate(h);home(picking);
            }));
        choice("close",RED,"删除服务器",null,()->{
            if(used(id(h))){toast("请先关闭使用这台服务器的标签页");return;}
            confirm("删除 "+name(h)+"？","同时删除已保存的登录凭据。","删除",()->{
                try{profiles.delete(id(h));home(picking);}catch(Exception e){toast(e.getMessage());}
            });
        });
    }
    private Switch persistenceSwitch(JSONObject host){
        Switch toggle=new Switch(this);
        toggle.setText("持久化");
        toggle.setTextColor(FG);
        toggle.setTextSize(16);
        toggle.setChecked(host.optBoolean("persistent",true));
        return toggle;
    }
    private void persistenceChoice(JSONObject host){
        LinearLayout box=row();pad(box,14,0);
        box.setBackground(rounded(0xff333330,12));
        add(box,badge("status",BLUE),39,39);gap(box,12);
        LinearLayout info=col();info.setGravity(Gravity.CENTER_VERTICAL);
        Switch toggle=persistenceSwitch(host);
        TextView note=name("",12,DIM);
        Runnable render=()->note.setText(toggle.isChecked()?
                (host.optInt("jump")!=0?"新连接优先由跳板机托管":"新连接优先保留远端会话"):"新连接使用普通 SSH");
        render.run();
        toggle.setOnCheckedChangeListener((button,on)->{
            if(on==host.optBoolean("persistent",true))return;
            try{
                JSONObject profile=profiles.get(id(host));
                profiles.save(profile.put("persistent",on).toString());
                host.put("persistent",on);
                JSONObject listed=find(id(host));
                if(listed!=null)listed.put("persistent",on);
                if(used(id(host)))toast("设置已保存，当前会话不变");
            }catch(Exception e){
                button.setChecked(!on);
                toast("无法保存持久化设置");
            }
            render.run();
        });
        add(info,toggle,-1,32);add(info,note,-1,21);fill(box,info);
        action(box,toggle::performClick);
        add(sheetBody,box,-1,66);gap(sheetBody,5);
    }
    private EditText field(LinearLayout target,String label,String value,String hint,float weight){
        LinearLayout box=col();pad(box,16,9);
        add(box,text(label,13,DIM),-1,21);
        EditText edit=input(value,hint);
        add(box,edit,-1,34);
        if(weight==0)add(target,box,-1,73);else add(target,box,0,73,weight);
        return edit;
    }
    private void node(LinearLayout holder,String icon,String label,int tint){
        LinearLayout group=col();group.setGravity(Gravity.CENTER);
        add(group,icon(icon,label,tint,null),40,36);
        TextView t=name(label,12,tint);t.setGravity(Gravity.CENTER);add(group,t,-1,22);fill(holder,group);
    }
    private LinearLayout route(String dest,JSONObject via){
        LinearLayout r=row();pad(r,9,6);node(r,"phone","本机",FG);
        add(r,code("···→",15,SUBTLE),38,-1);
        if(via!=null){node(r,"server",name(via),YELLOW);add(r,code("···→",15,SUBTLE),38,-1);}
        node(r,"term",dest.isEmpty()?"目标服务器":dest,FG);return r;
    }

    private void editor(JSONObject original){editor(original,false);}
    private String copyName(JSONObject source){
        String base=name(source);
        for(int n=1;;n++){
            String suffix=" 副本"+(n>1?" "+n:"");
            String candidate=base.substring(0,Math.min(base.length(),255-suffix.length()))+suffix;
            boolean exists=false;
            for(JSONObject item:servers)if(name(item).equals(candidate)){exists=true;break;}
            if(!exists)return candidate;
        }
    }
    private void editor(JSONObject original,boolean duplicate){
        boolean edit=original!=null&&!duplicate;
        JSONObject h=original!=null?original:new JSONObject();
        int draftId=edit?id(h):0;
        LinearLayout screen=page("editor"),bar=row();pad(bar,8,0);add(screen,bar,-1,58);
        add(bar,icon("back","返回",FG,()->home(picking)),42,-1);fill(bar,heading(duplicate?"复制服务器":edit?"编辑服务器":"添加服务器",20));
        LinearLayout fields=col();pad(fields,18,5);fill(screen,scroller(fields));
        label(fields,"连接信息");LinearLayout card=card();add(fields,card,-1,-2);
        EditText title=field(card,"名称",duplicate?copyName(h):name(h),"可选，默认使用主机名",0);
        line(card,16);
        EditText host=field(card,"主机名或 IP 地址",h.optString("host"),"host.example.net",0);
        host.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_URI|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        line(card,16);
        LinearLayout pair=row();add(card,pair,-1,-2);
        EditText user=field(pair,"用户名",h.optString("user"),"用户名",.68f);
        View divider=new View(this);divider.setBackgroundColor(LINE);add(pair,divider,1,46);
        EditText port=field(pair,"端口",h.optString("port","22"),"22",.32f);
        port.setInputType(InputType.TYPE_CLASS_NUMBER);
        port.setFilters(new InputFilter[]{new InputFilter.LengthFilter(5)});
        label(fields,"身份验证");LinearLayout auth=card();add(fields,auth,-1,-2);
        label(fields,"跳板机");LinearLayout proxy=card();add(fields,proxy,-1,-2);
        gap(fields,8);TextView hint=text("",13,DIM);add(fields,hint,-1,-2);gap(fields,16);
        LinearLayout persistence=card();pad(persistence,13,9);add(fields,persistence,-1,-2);
        Switch keep=persistenceSwitch(h);
        add(persistence,keep,-1,44);
        add(persistence,text("开启后优先保留远端会话，关闭后新连接使用普通 SSH。安装服务请点服务器右侧的 ⋮。",13,DIM),-1,-2);
        gap(fields,16);
        class Draft {
            boolean key="key".equals(h.optString("auth"));
            int jump=h.optInt("jump");
            String str(EditText t){return t.getText().toString().trim();}
            void render(){
                auth.removeAllViews();proxy.removeAllViews();
                add(auth,option("key",YELLOW,key?"SSH 私钥":"密码",edit&&h.optBoolean("saved")&&key=="key".equals(h.optString("auth"))?
                    "登录凭据已保存":key?"连接时从手机选择密钥文件":"连接成功后自动加密保存",()->{
                    hideIme();sheet("身份验证",false);
                    choice("key",YELLOW,"SSH 私钥","支持带口令的 OpenSSH 私钥",()->{key=true;render();});
                    choice("term",BLUE,"密码","首次连接时输入",()->{key=false;render();});
                }),-1,72);
                JSONObject via=find(jump);
                add(proxy,option("jump",GREEN,via==null?"直连":name(via),via==null?"不使用跳板机":userHost(via),()->{
                    hideIme();
                    if(edit&&gateway(id(h))){toast("这台服务器正在被用作跳板机");return;}
                    sheet("选择跳板机",false);
                    choice("go",FG,"直连","不使用跳板机",()->{jump=0;render();});
                    for(JSONObject j:servers)if(id(j)!=draftId&&j.optInt("jump")==0)
                        choice("server",GREEN,name(j),userHost(j),()->{
                            jump=id(j);render();
                        });
                }),-1,72);
                hint.setText(via==null?"可以选择已保存的直连服务器作为跳板机。":
                        "新建持久化会话时，跳板机 "+name(via)+" 会自动收到已保存的目标密码。普通 SSH 由手机完成认证。");
                if(via!=null){line(proxy,14);add(proxy,route(str(title),via),-1,91);}
            }
            void save(boolean go){
                if(str(host).isEmpty()){host.requestFocus();toast("请填写主机地址");return;}
                if(str(user).isEmpty()){user.requestFocus();toast("请填写用户名");return;}
                try{
                    JSONObject data=new JSONObject().put("id",draftId).put("name",str(title).isEmpty()?str(host):str(title))
                            .put("host",str(host)).put("port",Integer.parseInt(str(port))).put("user",str(user))
                            .put("auth",key?"key":"password").put("jump",jump).put("persistent",keep.isChecked());
                    int server=profiles.save(data.toString());
                    if(edit)directory.invalidate(owner(h));
                    refresh();
                    if(edit&&used(server))toast("已保存，下次连接生效，当前会话不变");
                    if(go)connect(find(server),picking||edit);else home(picking);
                }catch(NumberFormatException e){toast("请填写有效端口");}
                catch(Exception e){toast(e.getMessage());}
            }
        }
        Draft d=new Draft();d.render();
        title.setOnFocusChangeListener((v,focused)->{if(!focused&&d.jump!=0)d.render();});
        add(bar,link("保存",()->d.save(false)),64,50);
        LinearLayout actions=col();pad(actions,18,12);add(actions,button("保存并连接   →",true,()->d.save(true)),-1,52);
        add(screen,actions,-1,-2);
    }


    private enum Start { OPEN, RETRY, INSTALL }
    private final ExecutorService layoutWriter=Executors.newSingleThreadExecutor();
    private final class Split {
        PaneTree<Tab> tree;
        Tab focus;
        final String id;
        boolean dirty;
        Split(String id,PaneTree<Tab> tree,Tab focus){
            this.id=id;this.focus=focus;bind(tree);
        }
        void bind(PaneTree<Tab> model){
            tree=model;
            for(Tab t:tree.panes)t.split=tree.panes.size()==1?null:this;
        }
        void remove(Tab t){
            try{bind(tree.remove(t));}
            catch(org.json.JSONException e){throw new IllegalStateException(e);}
            t.split=null;
            if(focus==t)focus=tree.panes.get(0);
        }
        float ratio(JSONArray branch,double fraction,boolean done){
            try{
                tree=tree.resize(branch,fraction);
                JSONObject node=tree.root.getJSONObject("Split");
                for(int i=0;i<branch.length();i++)
                    node=node.getJSONObject(branch.getBoolean(i)?"right":"left").getJSONObject("Split");
                if(done){rememberTabs();save();}
                return (float)node.getDouble("fraction");
            }catch(org.json.JSONException e){throw new IllegalStateException(e);}
        }
        void save(){
            dirty=true;
            StringBuilder body=new StringBuilder();
            for(int i=0;i<tree.panes.size();i++){
                Tab t=tree.panes.get(i);
                if(t.local||!t.connected||!t.persistent||t.link==null||
                        !RelaySessions.endpoint(t.firstHop).equals(RelaySessions.endpoint(focus.firstHop)))return;
                body.append(t.sessionKey).append(' ').append(id).append(' ').append(t==focus?'1':'0')
                    .append(tree.paths.optString(i)).append('\n');
            }
            dirty=false;
            Ssh ssh=focus.link;
            JSONObject first=focus.firstHop;
            layoutWriter.execute(()->{
                try(java.io.InputStream in=getAssets().open("relay/save-layout.sh")){
                    String script=new java.util.Scanner(in,"US-ASCII").useDelimiter("\\A").next();
                    ssh.firstHop().exec("exec sh -c '"+script.replace("'","'\\''")+"'",body.toString().getBytes(java.nio.charset.StandardCharsets.US_ASCII));
                    runOnUiThread(()->{if(!destroyed)directory.invalidate(first);});
                }catch(Exception e){
                    runOnUiThread(()->{if(!destroyed){dirty=true;toast("分屏布局未能保存到服务器");}});
                }
            });
        }
    }
    private void splitPane(Tab at,boolean across){
        if(at!=currentTab||at.closed||at.ending)return;
        if(!at.local&&(!at.connected||at.link==null)){toast("请先连接服务器");return;}
        String cwd=at.local||at.persistent?null:at.display.remoteDirectory();
        if(!at.local&&!at.persistent&&cwd==null){toast("未收到远端目录，请在 Shell 提示符出现后重试");return;}
        Tab next=at.local?new Tab():new Tab(at);
        try{
            Split group=at.split;
            if(group==null){
                PaneTree<Tab> one=PaneTree.restore(java.util.Collections.singletonList(at),new JSONArray().put(""));
                group=new Split(java.util.UUID.randomUUID().toString().replace("-",""),one,at);
            }
            group.bind(group.tree.split(at,next,across));
            group.focus=next;group.dirty=true;
            next.hidden=at.hidden;
            openTabs.add(openTabs.indexOf(at)+1,next);currentTab=next;
            terminal();next.start(Start.OPEN,at,cwd);
        }catch(org.json.JSONException e){next.close();toast("无法继续拆分此布局");}
    }
    private View mountPane(Tab t){
        TerminalView v=t.display;
        if(v.getParent() instanceof ViewGroup old)old.removeView(v);
        applyMargins(v);v.applyFont(settings.getInt(FONT_PREF,TerminalView.DEFAULT_SP));
        v.setOnTouchListener((view,event)->{
            if(event.getActionMasked()==MotionEvent.ACTION_DOWN&&t!=currentTab&&t.split!=null&&currentTab.split==t.split){
                leaveSystemInput();
                Tab prev=currentTab;
                t.hidden=prev.hidden;
                t.title=prev.title;prev.title=null;
                currentTab=t;t.split.focus=t;
                prev.display.setForeground(null);
                markFocus(t);
                v.requestFocus();
                if(keyboard!=null){keyboard.cancelPresses();keyboard.setIme(t.ime);if(t.ime)t.changed();}
                if(zoomBox!=null)zoomBox.setVisibility(View.GONE);
                status();rememberTabs();t.split.save();
            }
            return false;
        });
        markFocus(t);
        return v;
    }
    private void markFocus(Tab t){
        if(t.split==null||t!=currentTab){t.display.setForeground(null);return;}
        android.graphics.drawable.GradientDrawable edge=new android.graphics.drawable.GradientDrawable();
        edge.setStroke(dp(1),BLUE);t.display.setForeground(edge);
    }
    // Match the tab's text size while retaining a constant spinner advance.
    private static final class SpinnerDots extends android.text.style.ReplacementSpan {
        public int getSize(android.graphics.Paint p,CharSequence text,int start,int end,android.graphics.Paint.FontMetricsInt fm){
            return Math.round(p.getTextSize()*.65f);
        }
        public void draw(android.graphics.Canvas c,CharSequence text,int start,int end,float x,int top,int y,int bottom,android.graphics.Paint p){
            float step=p.getTextSize()/4, mid=(top+bottom)/2f;
            int bits=text.charAt(start)&255;
            for(int n=0;n<8;n++)if((bits&(1<<n))!=0){
                int col=n<6?n/3:n-6,row=n<6?n%3:3;
                c.drawCircle(x+step*(.8f+col),mid+(row-1.5f)*step,step*.32f,p);
            }
        }
    }
    private final class Tab implements TerminalView.Callbacks, RimeEngine.Events {
        final JSONObject host,firstHop;
        final String routeKey;
        final RelaySessions.RemoteJump remoteJump;
        String sessionKey;
        boolean suspended,resumable,ending,wantsPersistence;
        boolean remoteOnly,expired,verified;
        long sessionChanged;
        boolean needsCheck(){
            return resumable&&!closed&&!ending&&(ended||connected&&persistent)&&sessionChanged!=0;
        }
        final Reconnect retry=new Reconnect();
        final Runnable retryTask=this::resumeRetry;
        boolean slow,reconnecting;
        void resumeRetry(){
            root.removeCallbacks(retryTask);
            if(!retry.pending()||closed||destroyed||suspended||!ended||ending||!resumable
                    ||currentTab!=this||!page.equals("term")||!hasWindowFocus())return;
            long wait=retry.remaining(SystemClock.elapsedRealtime());
            if(wait>0){
                root.postDelayed(retryTask,wait);
                return;
            }
            retry.cancel();
            if(configuredAs(find(id(host)))&&hasCredentials())start(Start.RETRY);
            else status();
        }
        void cancelRetry(){
            root.removeCallbacks(retryTask);
            retry.reset();
            slow=reconnecting=false;
        }
        private volatile boolean persistent;
        private volatile RelayInstaller.State relayState;
        private volatile String termType;
        private volatile String mode="普通 SSH";
        private volatile boolean legacy;
        Split split;
        volatile int viewFlags;
        TextView title;
        final TerminalView display;
        final RimeEngine chinese=new RimeEngine(MainActivity.this,this);
        final boolean local;
        volatile TermuxSession task;
        volatile Ssh link;
        volatile TransferFiles.Port transfer;
        FilePaste pasteJob;
        void cancelPaste(){if(pasteJob!=null)pasteJob.cancel();}
        boolean canPaste(){
            return connected&&!closed&&!ended&&!suspended&&!ending&&!destroyed&&currentTab==this
                    &&!display.previewing()&&(transfer==null||!transfer.busy());
        }
        void pasteClipboard(boolean manual){
            if(!canPaste()||pasteJob!=null){toast("请先激活终端并等待当前传输完成");return;}
            Ssh ssh=link;
            TermuxSession session=task;
            screenshots.begin(manual,clip->{
                if(!canPaste()||!page.equals("term")||pasteJob!=null||link!=ssh||task!=session){
                    toast("会话已变化，未粘贴");return;
                }
                pasteClip(clip,ssh,session);
            });
        }
        void pasteClip(ClipData clip,Ssh ssh,TermuxSession session){
            for(int i=0;i<clip.getItemCount();i++){
                android.net.Uri uri=clip.getItemAt(i).getUri();
                if(uri==null||!"content".equals(uri.getScheme()))continue;
                String jump=persistent&&(remoteJump!=null||host.optInt("jump")!=0)?sessionKey:null;
                pasteJob=new FilePaste(MainActivity.this,workers,clip,(paths,error)->{
                    pasteJob=null;
                    if(error!=null){toast(error);return;}
                    if(paths==null)return;
                    if(!canPaste()||ssh!=link||session!=task){toast("会话已变化，未粘贴路径");return;}
                    display.paste(paths);
                });
                pasteJob.start(ssh,session,jump);
                return;
            }
            ClipData.Item item=clip.getItemAt(0);
            CharSequence text=item.getText();
            if(text==null&&item.getUri()!=null)text=item.getUri().toString();
            if(text==null){toast("剪贴板没有可粘贴的内容");return;}
            String val=text.toString();
            if(val.length()>65536){toast("粘贴内容过长");return;}
            if(val.indexOf('\n')>=0||val.indexOf('\r')>=0||val.indexOf(27)>=0)
                confirm("粘贴多行或控制字符？","内容可能会直接执行，请先检查剪贴板。","粘贴",()->{
                    if(canPaste()&&link==ssh&&task==session)display.paste(val);
                });
            else display.paste(val);
        }
        volatile int cols=80,rows=24,pixelWidth,pixelHeight;
        volatile boolean connected,ended,closed;
        boolean ime,hidden;
        String reason="";
        Tab(){
            local=true;
            host=firstHop=new JSONObject();routeKey="";remoteJump=null;
            sessionKey=java.util.UUID.randomUUID().toString();
            display=new TerminalView(MainActivity.this,mono,this);
        }
        // A running transport keeps both endpoints even if its profile is edited.
        private static JSONObject snapshot(JSONObject profile){
            try{return new JSONObject(profile.toString());}
            catch(org.json.JSONException e){throw new IllegalArgumentException(e);}
        }
        boolean configuredAs(JSONObject saved){
            return !local&&RelaySessions.sameProfile(host,saved)&&RelaySessions.sameProfile(firstHop,owner(saved));
        }
        Tab(Tab source){
            local=false;host=snapshot(source.host);firstHop=snapshot(source.firstHop);
            routeKey=source.routeKey;remoteJump=source.remoteJump;
            sessionKey=java.util.UUID.randomUUID().toString().replace("-","");
            display=new TerminalView(MainActivity.this,mono,this);
        }
        Tab(JSONObject h){this(h,java.util.UUID.randomUUID().toString().replace("-",""));}
        Tab(JSONObject h,String key){this(h,key,null);}
        Tab(JSONObject h,String key,RelaySessions.RemoteJump jump){
            local=false;host=snapshot(h);firstHop=h.optInt("jump")==0?host:snapshot(owner(h));
            routeKey=RelaySessions.route(host,firstHop);
            remoteJump=jump;
            sessionKey=key;display=new TerminalView(MainActivity.this,mono,this);
        }
        boolean recoverable(){return !closed&&(resumable||persistent&&connected);}
        boolean matches(RelaySessions.Entry entry){
            return sessionKey.equals(entry.id)&&(remoteJump==null?entry.matches(host,firstHop):remoteJump.matches(host,entry));
        }
        String label(){return local?"Termux":remoteJump==null?name(host):remoteJump.selected.host;}
        String pathLabel(){return local?"本机":remoteJump==null&&host.optInt("jump")==0?"直连":"经 "+name(firstHop);}
        boolean live(Ssh ssh){return link==ssh&&!closed&&!destroyed;}
        boolean delayed(){return persistent&&connected&&(slow||offline);}
        String state(){return delayed()?"网络不稳定":retry.pending()?"等待重连":reconnecting?"正在重连":
                suspended?(verified?"可恢复":"待核对"):connected?(persistent?"已持久化":"已连接"):ended?"已断开":"正在连接";}
        int color(){return delayed()||retry.pending()||reconnecting?YELLOW:suspended?BLUE:connected?GREEN:ended?RED:YELLOW;}
        private final java.util.concurrent.atomic.AtomicBoolean titleQueued=new java.util.concurrent.atomic.AtomicBoolean();
        private volatile String dynamicTitle="";
        public void titleChanged(String value){
            StringBuilder clean=new StringBuilder();
            value.codePoints().filter(c->!Character.isISOControl(c)).limit(128).forEach(clean::appendCodePoint);
            String next=clean.toString().trim();
            if(next.equals(dynamicTitle))return;
            dynamicTitle=next;
            if(titleQueued.compareAndSet(false,true))root.postOnAnimation(()->{
                titleQueued.set(false);
                if(!closed&&!destroyed)updateTitle();
            });
        }
        void updateTitle(){
            if(title==null||split!=null&&split.focus!=this)return;
            boolean attached=connected&&persistent;
            String current=dynamicTitle;
            String label=(attached&&display.previewing()?"预览 · ":"")+(connected&&!current.isEmpty()?current:label());
            String prefix=attached?"● ":resumable?"○ ":"";
            SpannableString marked=new SpannableString(prefix+label);
            if(!prefix.isEmpty())
                marked.setSpan(new ForegroundColorSpan(delayed()||retry.pending()||reconnecting?YELLOW:attached?GREEN:BLUE),0,1,Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            if(!label.isEmpty() && label.charAt(0)>=0x2800 && label.charAt(0)<=0x28ff)
                marked.setSpan(new SpinnerDots(),prefix.length(),prefix.length()+1,Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            title.setText(marked);
            title.setContentDescription(label+(attached?"，持久化会话":resumable?"，持久化会话待恢复":""));
        }
        private void startTermux(){
            if(task!=null)task.close();
            connected=ended=false;reason="";display.reset();
            final class Local implements TermuxSession.Events {
                final TermuxSession session=new TermuxSession(this);
                boolean active(){return !closed&&!destroyed&&session==task;}
                public void launch(int port,String credentials) throws IOException{
                    if(!active())throw new IOException();
                    TermuxLauncher.start(MainActivity.this,port,credentials);
                }
                public void connected(){
                    if(!active())return;
                    connected=true;
                    session.resize(cols,rows,pixelWidth,pixelHeight);
                    runOnUiThread(()->{if(active()){status();askNotifications();}});
                }
                public void data(byte[] bytes){if(active())display.feed(bytes);}
                public void ended(String error){
                    runOnUiThread(()->{
                        if(!active())return;
                        if(error==null){removeTab(Tab.this,true);return;}
                        cancelPaste();connected=false;ended=true;reason=error;status();syncService();
                    });
                }
            }
            Local source=new Local();task=source.session;
            status();syncService();
            workers.execute(()->source.session.run(cols,rows,pixelWidth,pixelHeight));
        }
        void start(){start(Start.OPEN);}
        void start(Start request){start(request,null,null);}
        void start(Start request,Tab parent,String cwd){
            if(closed||ending)return;
            root.removeCallbacks(retryTask);
            if(request==Start.RETRY)retry.cancel();else retry.reset();
            slow=false;
            if(local){startTermux();return;}
            if(parent==null&&remoteJump!=null&&(!resumable||request==Start.INSTALL)){showRecovery();return;}
            JSONObject saved=find(id(host));
            if(ended&&!configuredAs(saved)){
                if(saved==null||owner(saved)==null){toast("服务器配置不可用");return;}
                boolean sameRoute=routeKey.equals(RelaySessions.route(saved,owner(saved)));
                if(!sameRoute&&(resumable||request==Start.RETRY)){
                    if(request!=Start.RETRY)toast("原会话的连接路径已更改，请刷新恢复列表");
                    return;
                }
                if(remoteJump!=null&&!remoteJump.owns(saved)){showRecovery();return;}
                // Never send an existing handle to a different account or gateway.
                boolean resume=sameRoute&&resumable;
                Tab next=resume?new Tab(saved,sessionKey,remoteJump):new Tab(saved);
                next.resumable=resume;next.remoteOnly=resume&&remoteOnly;
                if(split!=null){
                    Split g=split;
                    java.util.Collections.replaceAll(g.tree.panes,this,next);
                    java.util.Collections.replaceAll(g.tree.handles,this,next);
                    if(g.focus==this)g.focus=next;
                    next.split=g;split=null;
                }
                openTabs.set(openTabs.indexOf(this),next);
                close();
                if(currentTab==this)currentTab=next;
                if(page.equals("term")&&currentTab!=null&&(currentTab==next||next.split!=null&&currentTab.split==next.split))terminal();
                rememberTabs();next.start(request);return;
            }
            final boolean recovering=resumable;
            // A retry of a failed *creation* is a new session. Never recycle a
            // previous device's handle or an unconsumed jump password.
            if(!recovering&&link!=null)sessionKey=java.util.UUID.randomUUID().toString().replace("-","");
            expired=false;
            final boolean install=request==Start.INSTALL;
            final boolean usePersistence=install||recovering||host.optBoolean("persistent",true);
            wantsPersistence=usePersistence;
            if(transfer!=null)transfer.close();
            if(ime){stopIme();if(currentTab==this&&keyboard!=null)keyboard.setIme(false);}
            viewFlags=0;suspended=false;persistent=false;legacy=false;relayState=null;mode="普通 SSH";
            connected=false;ended=false;reason="";reconnecting=recovering;
            if(!recovering)display.reset();
            if(parent!=null){
                persistent=wantsPersistence=parent.persistent;
                relayState=parent.relayState;
                mode=parent.mode;
                legacy=parent.legacy;
            }
            final class Source implements Ssh.Listener{
                final Ssh ssh=new Ssh(this);
                final TransferFiles.Port port=files.new Port(name(host),display,ssh,
                        ()->live(ssh)&&currentTab==Tab.this&&page.equals("term"));
                final RelayViewport viewport=new RelayViewport(port::feed,(c,r,owner)->{
                    if(!live(ssh))return;
                    display.remoteSize(c,r,owner);
                    port.setOwner(owner);
                }).capabilities(flags->{
                    if(!live(ssh))return;
                    if(flags==5&&viewFlags==4)ssh.clearGroupTag();
                    viewFlags=flags;
                });
                NativePrompts.Auth target,proxy;
                volatile byte[] verifiedGatewayKey;
                boolean pendingUpdate;
                String recoveryError;
                boolean probeInterrupted;
                final String device=readDevice();
                public String deviceName(){return device;}
                public String loginScript() throws java.io.IOException {
                    return new String(RelayInstaller.asset(MainActivity.this,"login.sh"),java.nio.charset.StandardCharsets.UTF_8);
                }
                public byte[] terminfoScript() throws java.io.IOException {
                    return RelayInstaller.asset(MainActivity.this,"terminfo.sh");
                }
                private String readDevice(){
                    String label=null;
                    try{label=android.provider.Settings.Global.getString(getContentResolver(),"device_name");}
                    catch(SecurityException ignored){}
                    return label==null||label.trim().isEmpty()?Build.MODEL:label;
                }
                public boolean resuming(){return recovering;}
                public boolean automatic(){return request==Start.RETRY;}
                public void slow(boolean delayed){
                    runOnUiThread(()->{
                        if(!live(ssh)||!connected)return;
                        slow=delayed;
                        status();
                    });
                }
                public boolean viewport(){return persistent&&relayState==RelayInstaller.State.READY;}
                public void prepare(){
                    try{
                        if(!live(ssh))return;
                        if(automatic()){
                            // Resume only on a saved, pinned first hop. Never prompt, create
                            // another shell, or forward the target password during a retry.
                            JSONObject saved=profiles.get(id(firstHop));
                            if(!RelaySessions.sameProfile(saved,firstHop)){
                                ended("服务器配置已变化");return;
                            }
                            Ssh.Host login=prompts.savedHost(saved);
                            if(login==null||!live(ssh)){ended("请手动连接");return;}
                            ssh.connect(login,null,cols,rows,pixelWidth,pixelHeight);
                            return;
                        }
                        // Only the saved first hop is a login endpoint. A
                        // discovered destination is never passed to SSH.
                        if(remoteJump!=null){
                            JSONObject first=profiles.get(id(firstHop));
                            if(!remoteJump.owns(first)){ended("跳板机配置已变化");return;}
                            proxy=prompts.login(first,true);
                            if(proxy==null||!live(ssh)){ended("已取消连接");return;}
                            ssh.connect(proxy.host,null,cols,rows,pixelWidth,pixelHeight);
                            return;
                        }
                        int j=host.optInt("jump");
                        if(j!=0){
                            proxy=prompts.login(firstHop,true);
                            if(proxy==null||!live(ssh)){ended("已取消连接");return;}
                            Ssh.Host address=new Ssh.Host(host.getString("host"),host.getInt("port"),
                                    host.getString("user"),null,null,null);
                            ssh.connect(address,proxy.host,cols,rows,pixelWidth,pixelHeight);
                            return;
                        }
                        target=prompts.login(host,false);
                        if(target==null||!live(ssh)){ended("已取消连接");return;}
                        ssh.connect(target.host,null,cols,rows,pixelWidth,pixelHeight);
                    }catch(Exception e){ended(e instanceof IOException?e.getMessage():"凭据读取失败");}
                }
                public Ssh.Host targetCredentials(Ssh.Host endpoint) throws Exception {
                    if(!live(ssh))return null;
                    target=prompts.login(host,false);
                    return target==null?null:target.host;
                }
                public byte[] jumpPassword(){
                    if(request==Start.RETRY||recovering||!live(ssh)||!persistent||host.optInt("jump")==0
                            ||!"password".equals(host.optString("auth"))||proxy==null||verifiedGatewayKey==null
                            ||!prompts.pinned(proxy.host.host,proxy.host.port,verifiedGatewayKey))return null;
                    try{
                        if(relayState==null||!relayState.shared()){
                            if(profiles.get(id(host)).optBoolean("saved"))
                                runOnUiThread(()->{if(live(ssh))toast("请升级跳板机持久化服务以使用保存的密码，本次请手动输入");});
                            return null;
                        }
                        return profiles.savedJumpPassword(host,firstHop);
                    }catch(Exception unavailable){return null;}
                }
                public void jumpPasswordFailed(){
                    runOnUiThread(()->{if(live(ssh))toast("跳板机未能接收密码，请在终端手动输入");});
                }
                public boolean verify(String address,int port,String algo,byte[] key){
                    try{
                        if(automatic()||remoteJump!=null)return live(ssh)&&prompts.pinned(address,port,key);
                        if(!live(ssh)||!prompts.verify(address,port,algo,key)||!live(ssh))return false;
                        if(proxy!=null&&proxy.host.host.equals(address)&&proxy.host.port==port
                                &&firstHop.optString("host").equals(address)&&firstHop.optInt("port")==port
                                &&firstHop.optString("user").equals(proxy.host.user))verifiedGatewayKey=key;
                        return true;
                    }
                    catch(Exception e){return false;}
                }
                public String prepareRelay(Ssh.Remote remote) throws Exception {
                    if(!live(ssh))return null;
                    boolean via=remoteJump!=null||host.optInt("jump")!=0;
                    String owner=via?"跳板机":"服务器";
                    if(!usePersistence){
                        mode="普通 SSH · 连接时持久化已关闭";
                        return null;
                    }
                    try {
                        RelayInstaller installer=RelayInstaller.detect(MainActivity.this,remote);
                        if(installer==null){
                            relayState=RelayInstaller.State.UNAVAILABLE;
                            mode="普通 SSH · 暂不支持此平台";
                            if(install)runOnUiThread(()->{if(live(ssh))toast("持久化服务需要 Linux x86_64 或 aarch64");});
                            return null;
                        }
                        RelayInstaller.State state=relayState=installer.probe(remote);
                        if(!live(ssh))return null;
                        if(install){
                            // Only a confirmed menu action may change the first hop.
                            // Compatible versions can share a READY marker. Let the
                            // installer compare the binary and protect live sessions.
                            if(!installer.install(remote)){
                                pendingUpdate=true;
                                ssh.close();
                                return null;
                            }
                            relayState=RelayInstaller.State.READY;
                        }else if(state==RelayInstaller.State.UNAVAILABLE){
                            mode="普通 SSH · "+owner+"未检测到可用的持久化服务";
                            return null;
                        }else if(via&&state==RelayInstaller.State.DIRECT_ONLY){
                            mode="普通 SSH · 跳板机的旧版服务只支持直连，请更新";
                            return null;
                        }else{
                            legacy=state!=RelayInstaller.State.READY;
                        }
                        if(!live(ssh))return null;
                        if(recovering){
                            // A directory result may have gone stale since the user
                            // tapped it. Verify its full ID and route on this login.
                            if(relayState.shared()){
                                RelaySessions.Entry entry=RelaySessions.read(remote).find(sessionKey);
                                if(entry==null||!matches(entry)){
                                    recoveryError=entry==null?"远端会话已结束":"远端会话与所选连接不匹配";
                                    return null;
                                }
                            }else if(remoteOnly||remoteJump!=null){
                                recoveryError="服务版本不支持跨设备恢复";
                                return null;
                            }
                        }
                        if(install&&!host.optBoolean("persistent",true)){
                            profiles.installed(host,firstHop);
                            runOnUiThread(MainActivity.this::refresh);
                        }
                        persistent=true;mode="持久化 · 由服务器托管";
                        return sessionKey;
                    } catch(InterruptedException e){throw e;}
                    catch(Exception unavailable){
                        probeInterrupted=Ssh.retryable(unavailable);
                        mode="普通 SSH · 无法检查"+owner+"上的持久化服务";
                        if(install)runOnUiThread(()->{if(live(ssh))toast("未能启用持久化服务，请检查用户级 systemd。已使用普通 SSH");});
                        return null;
                    }
                }
                public void connected(){
                    if(!live(ssh))return;
                    try{if(proxy!=null)proxy.persist();if(target!=null)target.persist();}
                    catch(Exception e){runOnUiThread(()->toast("系统密钥库无法保存凭据"));}
                    finally{target=null;proxy=null;}
                    if(!live(ssh))return;
                    if(recovering)display.reset();
                    termType=ssh.termType();
                    connected=true;
                    runOnUiThread(()->{if(live(ssh)){
                        reconnecting=false;
                        retry.connected(SystemClock.elapsedRealtime());
                        ssh.resize(cols,rows,pixelWidth,pixelHeight);
                        if(persistent){
                            remoteOnly=false;resumable=true;sessionChanged=System.nanoTime();
                            rememberTabs();
                            if(split!=null&&split.dirty)split.save();
                        }
                        directory.invalidate(firstHop);
                        if(recoveryBody!=null)querySessions();
                        status();askNotifications();
                    }});
                }
                public void data(byte[] data){
                    if(!live(ssh))return;
                    if(viewport())viewport.feed(data);else port.feed(data);
                }
                public void ended(String cause){
                    if(live(ssh))viewport.flush();
                    port.close();
                    proxy=null;target=null;
                    runOnUiThread(()->{
                        if(!live(ssh))return;
                        if(pendingUpdate){
                            removeTab(Tab.this,true);
                            new AlertDialog.Builder(MainActivity.this)
                                .setTitle("pico-server 升级待完成")
                                .setMessage("原有会话已保留。请先保存工作，在「恢复会话」中检查会话，结束全部会话后再点一次「安装 pico-server」。只断开连接仍会保留会话。")
                                .setPositiveButton("知道了",null).show();
                            return;
                        }
                        // A successful listing may lose the session before resume.
                        // Exit 4 means "no such ID", even though it isn't exit 0.
                        boolean gone=ssh.relayResult()==Ssh.RelayResult.FINISHED
                                ||(recoveryError!=null&&relayState!=null&&relayState.shared());
                        if(gone||(connected&&ssh.exitedNormally())){
                            if(persistent||gone)directory.invalidate(firstHop);
                            if(recoveryBody!=null)checkSoon();
                            // The shell already ended. Never send an extra relay "end".
                            removeTab(Tab.this,true);
                            return;
                        }
                        boolean attached=connected&&persistent;
                        reconnecting=slow=false;
                        reason=recoveryError==null?cause:recoveryError;cancelPaste();connected=false;ended=true;
                        if(attached||recoveryError!=null)directory.invalidate(firstHop);
                        if(attached&&!recovering&&ssh.relayResult()==Ssh.RelayResult.REJECTED){
                            expired=true;remoteOnly=false;resumable=false;rememberTabs();
                        }else if(!ending&&resumable&&!expired&&recoveryError==null
                                &&ssh.relayResult()==Ssh.RelayResult.DISCONNECTED
                                &&(attached||recovering&&(ssh.transportFailure()||probeInterrupted))
                                &&hasCredentials()){
                            retry.schedule(SystemClock.elapsedRealtime());
                            resumeRetry();
                        }
                        if(resumable){
                            sessionChanged=System.nanoTime();
                            if(currentTab!=Tab.this||!page.equals("term")||!retry.pending())checkSoon();
                        }
                        status();syncService();drawRecovery();
                    });
                }
            }
            Source src=new Source();link=src.ssh;transfer=src.port;
            status();syncService();
            if(parent==null)workers.execute(src::prepare);
            else if(!src.ssh.splitFrom(parent.link,cwd,persistent?parent.sessionKey:null,
                    persistent?sessionKey:null,cols,rows,pixelWidth,pixelHeight)){
                src.ended("原连接已关闭");
            }
        }
        private boolean hasCredentials(){
            try{
                return prompts.canInspect(profiles.get(id(firstHop)));
            }catch(Exception e){return false;}
        }
        public void userInput(){
            if(this==currentTab&&split!=null&&connected)
                for(Tab t:split.tree.panes)if(t!=this&&t.connected&&t.link!=null)t.link.followInput(t.viewFlags);
        }
        public void send(byte[] data){
            if(closed||!connected)return;
            if(local){task.send(data);return;}
            Ssh ssh=link;if(ssh!=null&&(transfer==null||!transfer.busy()))ssh.send(data);
        }
        public void viewportChanged(){
            if(closed||destroyed||title==null)return;
            updateTitle();
            if(arrangeTabs!=null)arrangeTabs.run();
        }
        public void size(int c,int r,int w,int h){
            if(c==cols&&r==rows&&w==pixelWidth&&h==pixelHeight)return;
            cols=c;rows=r;pixelWidth=w;pixelHeight=h;
            if(task!=null&&connected)task.resize(c,r,w,h);
            Ssh ssh=link;if(ssh!=null)ssh.resize(c,r,w,h);
        }
        public void zoom(int sp){
            settings.edit().putInt(FONT_PREF,sp).apply();
            showZoom(sp);
        }
        public void copyScreen(String s){
            EditText content=input("","");content.setText(s);content.setSingleLine(false);
            content.setTextSize(13);content.setMaxLines(16);content.setShowSoftInputOnFocus(false);pad(content,16,10);
            content.setTextIsSelectable(true);
            new AlertDialog.Builder(MainActivity.this).setTitle("可见文本").setView(content)
                .setPositiveButton("复制",(d,w)->{
                    int a=content.getSelectionStart(),b=content.getSelectionEnd();
                    String value=a>=0&&b>=0&&a!=b?s.substring(Math.min(a,b),Math.max(a,b)):s;
                    getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText(getString(R.string.app_name),value));
                }).setNegativeButton("关闭",null).show();
        }
        public void typed(String key,boolean ctrl,boolean alt,boolean shift){
            if(ime)chinese.key(key,ctrl,alt,shift);
            else direct(key,ctrl,alt,shift);
        }
        public void direct(String key,boolean ctrl,boolean alt,boolean shift){
            if(!closed)display.key(key,ctrl,alt,shift);
        }
        public void commit(String text){if(!closed)display.commit(text);}
        public void changed(){
            if(closed)return;
            if(systemInput==this)return;
            display.preedit(chinese.rawKeys());
            if(this==currentTab&&keyboard!=null)keyboard.candidates(chinese.preedit(),chinese.candidates());
        }
        public void unavailable(){
            ime=false;display.preedit("");
            if(this==currentTab){
                if(keyboard!=null)keyboard.setIme(false);
                toast("万象拼音加载失败，请检查可用存储空间后重试");
            }
        }
        void stopIme(){ime=false;chinese.stop();display.preedit("");}
        void close(){closed=true;cancelPaste();cancelRetry();if(task!=null)task.close();if(transfer!=null)transfer.close();chinese.stop();connected=false;if(link!=null)link.close();display.dispose();}
    }

    private void syncService(){
        boolean active=false;
        for(Tab t:openTabs)active|=!t.closed&&!t.ended;
        if(active==foreground)return;
        Intent svc=new Intent(this,SessionService.class);
        if(active){
            try{startForegroundService(svc);foreground=true;}
            catch(RuntimeException e){toast("系统暂不允许保持后台会话");}
        }else {stopService(svc);foreground=false;}
    }
    private void newTabOnCurrentServer(Tab tab){
        if(tab!=currentTab||tab.closed)return;
        if(tab.local){openTermux();return;}
        // For an unconfigured jump, tab.host is the gateway, not the target.
        JSONObject target=tab.remoteJump==null?find(id(tab.host)):tab.remoteJump.savedTarget(find(id(tab.firstHop)),servers);
        if(target==null){
            toast("此跳板会话的目标尚未保存，请长按＋添加服务器");
            return;
        }
        connect(target,true);
    }
    private void connect(JSONObject h,boolean force){
        if(owner(h)==null){toast("找不到跳板机");return;}
        picking=false;
        if(!force){
            Tab match=null;
            for(Tab t:openTabs)if(t.remoteJump==null&&t.configuredAs(h)&&t.wantsPersistence==h.optBoolean("persistent",true)){
                if(match==null||(!match.resumable&&t.resumable))match=t;
            }
            if(match!=null){
                if(match.split!=null)match=match.split.focus;
                currentTab=match;terminal();if(match.ended)match.start();return;
            }
        }
        openTab(h,Start.OPEN);
    }
    private void installChoice(JSONObject host){
        JSONObject via=find(host.optInt("jump"));
        String detail=via==null?"在新标签页开启持久化会话":"安装到跳板机 "+name(via);
        choice("server",GREEN,"安装 pico-server",detail,()->requestInstall(host));
    }
    private void requestInstall(JSONObject host){
        JSONObject via=find(host.optInt("jump"));
        if(host.optInt("jump")!=0&&via==null){toast("找不到跳板机");return;}
        String location=via==null?userHost(host):"仅安装到跳板机 "+name(via)+" · "+userHost(via)
                +"\n\n由跳板机上的 OpenSSH 连接 "+userHost(host)+"。首次连接请核对目标指纹。";
        confirm("安装 pico-server？",location+"\n\n通过 SSH 安装到 ~/.local/bin/pico-server，启用用户服务 pico-server.service。\n\n安装后会开启持久化，并在新标签页连接。升级遇到已有会话时会保留它们，暂不重启服务。",
                "安装并连接",()->openTab(host,Start.INSTALL));
    }
    private void openTab(JSONObject h,Start request){
        picking=false;
        Tab t=new Tab(h);openTabs.add(t);currentTab=t;terminal();t.start(request);
    }
    private void removeTab(Tab tab){removeTab(tab,false);}
    private void removeTab(Tab tab,boolean automatic){
        int index=openTabs.indexOf(tab);
        if(index<0)return;
        boolean selected=currentTab==tab;
        Split group=tab.split;
        if(group!=null)group.remove(tab);
        openTabs.remove(index).close();
        if(selected&&group!=null)currentTab=group.focus;
        else if(selected){
            currentTab=openTabs.isEmpty()?null:openTabs.get(Math.max(0,index-1));
            // Closing another shell must not reconnect a suspended session.
            if(currentTab!=null&&currentTab.suspended&&page.equals("term"))selectVisibleTab();
        }
        if(currentTab!=null&&currentTab.split!=null)currentTab=currentTab.split.focus;
        rememberTabs();syncService();
        if(automatic&&!page.equals("term")){
            // A background exit must not steal focus from the server editor.
            if(currentTab==null&&picking&&page.equals("home"))home(false);
            else{
                if(currentTab==null)picking=false;
                status();drawRecovery();
            }
        }else if(currentTab==null||currentTab.suspended)home(false);
        else if(automatic&&group==null&&!selected&&tab.title!=null&&tab.title.getParent() instanceof FrameLayout holder
                &&holder.getParent() instanceof LinearLayout strip){
            // Keep the visible terminal, keyboard and IME composition intact.
            int slot=strip.indexOfChild(holder);
            strip.removeViews(Math.max(0,slot-1),2); // chip plus one adjacent gap
            tab.title=null;
            if(arrangeTabs!=null)arrangeTabs.run();
            drawRecovery();
        }else terminal();
    }
    private void closeTab(Tab tab){
        if(tab.ending)return;
        if(!tab.connected||!tab.persistent){removeTab(tab);return;}
        Ssh link=tab.link;
        tab.ending=true;
        workers.execute(()->{
            boolean ended=link.endRelay(tab.sessionKey);
            runOnUiThread(()->{
                if(destroyed||tab.closed)return;
                tab.ending=false;
                if(ended||link.relayResult()==Ssh.RelayResult.FINISHED){
                    directory.invalidate(tab.firstHop);removeTab(tab);
                }
                else toast("无法确认远端已退出，已保留此标签页");
            });
        });
    }
    private void detach(Tab t){
        Split group=t.split;
        if(group!=null)group.remove(t);
        disconnect(t);
        if(group!=null)currentTab=group.focus;
        else selectVisibleTab();
        rememberTabs();syncService();
        if(group==null)home(false);else terminal();
    }
    private void selectVisibleTab(){
        currentTab=null;
        for(Tab other:openTabs)if(!other.suspended&&!other.closed){
            currentTab=other.split==null?other:other.split.focus;
            break;
        }
    }
    private void disconnect(Tab t){
        t.cancelRetry();
        Ssh old=t.link;t.link=null;
        if(t.transfer!=null)t.transfer.close();
        // Finish queued layout writes before releasing the SSH channel.
        if(old!=null)layoutWriter.execute(old::close);
        directory.invalidate(t.firstHop);
        // Explicitly detached panes belong to the remote directory, not the local tab cache.
        t.transfer=null;
        t.stopIme();
        openTabs.remove(t);
        t.close();
    }
    private void status(){
        if(destroyed)return;
        if(page.equals("home")){refresh();showList();return;}
        if(message==null)return;
        for(Tab tab:openTabs)tab.updateTitle();
        Tab t=currentTab;
        message.setVisibility(t.connected&&!t.delayed()?View.GONE:View.VISIBLE);
        message.setTextColor(t.ended&&!t.retry.pending()?RED:YELLOW);
        String retry=t.expired?(t.remoteJump==null?"点按新建连接":"点按查看会话"):"点按重连";
        if(t.delayed())message.setText(offline?"网络已断开，等待恢复":"网络响应慢，请勿重复提交");
        else if(t.retry.pending())message.setText((offline?"等待网络恢复":"正在自动重连")+"   ·   点按立即重试");
        else message.setText(t.ended?t.reason+"   ·   "+retry:(t.reconnecting?"正在重连 ":"正在连接 ")+t.label()+"…");
    }
    private int tabCount(){
        int n=0;
        for(Tab t:openTabs)if(t.split==null||t.split.focus==t)n++;
        return n;
    }
    private void terminal(){
        final Tab selected=currentTab;
        if(selected==null){home(false);return;}
        if(selected.split!=null)selected.split.focus=selected;
        if(selected.resumable)rememberTabs();
        LinearLayout p=page("term");
        LinearLayout bar=row();bar.setBackgroundColor(TAB_BG);pad(bar,3,0);
        add(p,bar,-1,TAB_BAR_DP);
        add(bar,icon("back","服务器列表",FG,()->home(false)),36,-1);
        gap(bar,3);
        HorizontalScrollView scroll=new HorizontalScrollView(this);scroll.setHorizontalScrollBarEnabled(false);
        fill(bar,scroll);
        LinearLayout tabs=row();scroll.addView(tabs,new HorizontalScrollView.LayoutParams(-2,-1));
        HashSet<Split> rendered=new HashSet<>();
        for(Tab entry:openTabs){
            if(entry.split!=null&&!rendered.add(entry.split))continue;
            Tab t=entry.split==null?entry:entry.split.focus;
            boolean current=t==selected;
            if(tabs.getChildCount()>0)gap(tabs,4);
            FrameLayout holder=new FrameLayout(this);
            TextView label=code(t.label(),13,current?0xfff0f0f1:0xffa9aaac);
            t.title=label;
            label.setSingleLine(true);
            label.setEllipsize(android.text.TextUtils.TruncateAt.END);
            holder.setTag(t.label());
            label.setGravity(Gravity.CENTER);label.setMinWidth(dp(49));label.setMaxWidth(dp(138));pad(label,5,0);
            label.setBackground(rounded(current?0xff626366:0xff48494c,6));
            holder.addView(label,new FrameLayout.LayoutParams(-1,dp(TAB_FACE_DP),Gravity.CENTER));
            holder.setSelected(current);
            action(holder,()->{
                if(current)return;
                currentTab=t;
                terminal();
            });
            holder.setOnLongClickListener(v->{if(!current){currentTab=t;terminal();}menu(false);return true;});
            add(tabs,holder,-2,TAB_BAR_DP);
        }
        // Split the viewport evenly unless long names require horizontal scrolling.
        Runnable arrange=()->{
            int width=scroll.getWidth();
            int count=(tabs.getChildCount()+1)/2;
            if(width<=0||count==0)return;
            int each=Math.max(1,(width-dp(4)*(count-1))/count);
            for(int i=0;i<tabs.getChildCount();i+=2){
                FrameLayout holder=(FrameLayout)tabs.getChildAt(i);
                TextView label=(TextView)holder.getChildAt(0);
                int required=Math.min(dp(138),(int)Math.ceil(label.getPaint().measureText((String)holder.getTag()))+dp(24));
                int pixels=Math.min(width,Math.max(each,Math.max(dp(56),required)));
                ViewGroup.LayoutParams params=holder.getLayoutParams();
                if(params.width!=pixels){params.width=pixels;holder.setLayoutParams(params);}
                if(holder.isSelected())holder.post(()->scroll.scrollTo(holder.getLeft()-(width-holder.getWidth())/2,0));
            }
        };
        arrangeTabs=arrange;
        scroll.addOnLayoutChangeListener((v,l,top,right,b,ol,ot,or,ob)->arrange.run());
        View plus=icon("plus","新建标签页",FG,()->newTabOnCurrentServer(currentTab));
        plus.setOnLongClickListener(v->{home(true);return true;});
        add(bar,plus,36,-1);
        add(bar,icon("more","会话菜单",FG,()->menu(true)),32,-1);
        FrameLayout viewing=new FrameLayout(this);fill(p,viewing);
        View content=selected.split==null?mountPane(selected):
                new SplitView<>(this,selected.split.tree,this::mountPane,selected.split::ratio).build();
        viewing.addView(content,new FrameLayout.LayoutParams(-1,-1));
        message=text("",14,YELLOW);message.setGravity(Gravity.CENTER);
        pad(message,14,12);message.setBackground(rounded(0xf32c2b28,15));
        action(message,()->{if(currentTab.ended)currentTab.start();});
        FrameLayout.LayoutParams msg=new FrameLayout.LayoutParams(-2,-2,Gravity.CENTER);msg.setMargins(dp(15),0,dp(15),0);
        viewing.addView(message,msg);
        zoomBox=row();zoomBox.setBackground(rounded(0xf5161615,14));zoomBox.setVisibility(View.GONE);
        add(zoomBox,link("−",()->currentTab.display.setFont(currentTab.display.font()-1)),44,-1);
        zoomLabel=code("",14,FG);zoomLabel.setGravity(Gravity.CENTER);
        add(zoomBox,zoomLabel,52,-1);
        add(zoomBox,link("+",()->currentTab.display.setFont(currentTab.display.font()+1)),44,-1);
        add(zoomBox,link("还原",()->currentTab.display.setFont(TerminalView.DEFAULT_SP)),60,-1);
        FrameLayout.LayoutParams zoom=new FrameLayout.LayoutParams(-2,dp(44),Gravity.RIGHT|Gravity.BOTTOM);
        zoom.bottomMargin=dp(12);zoom.rightMargin=dp(12);viewing.addView(zoomBox,zoom);
        if(!selected.hidden){
            keyboard=new KeyboardView(this,haptics,new KeyboardView.Listener(){
                public void key(String name,boolean ctrl,boolean alt,boolean shift){currentTab.typed(name,ctrl,alt,shift);}
                public void choose(int index,String word){if(currentTab.ime)currentTab.chinese.choose(index,word);}
                public void ime(boolean enable){showKeyboard(enable);}
                public void systemIme(){enterSystemInput(currentTab);}
            });
            applyKeyboardSpacing();
            keyboard.setIme(selected.ime);add(p,keyboard,-1,-2);
            if(selected.ime)selected.changed();
        } else add(p,link("显示键盘",()->{currentTab.hidden=false;terminal();}),-1,42);
        selected.display.requestFocus();
        for(Tab pane:selected.split==null?java.util.Collections.singletonList(selected):selected.split.tree.panes){
            if(pane.suspended)pane.start();
            else pane.resumeRetry();
        }
        status();
    }
    private void enterSystemInput(Tab tab){
        if(systemInput!=null||keyboard==null||tab!=currentTab)return;
        systemInput=tab;
        imeShown=false;
        keyboard.setVisibility(View.GONE);
        TerminalView view=tab.display;
        view.preedit("");
        view.requestFocus();
        view.useSystemIme(true);
        view.post(()->{
            if(systemInput==tab)getSystemService(InputMethodManager.class).showSoftInput(view,0);
        });
    }
    private void leaveSystemInput(){
        Tab tab=systemInput;
        if(tab==null)return;
        systemInput=null;
        imeShown=false;
        tab.display.useSystemIme(false);
        hideIme();
        keyboard.setVisibility(View.VISIBLE);
        if(tab==currentTab&&tab.ime&&!tab.closed)tab.changed();
    }
    @Override void imeVisibility(boolean visible){
        if(systemInput==null)return;
        if(visible)imeShown=true;
        else if(imeShown){
            Tab owner=systemInput;
            imeShown=false;
            root.post(()->{if(systemInput==owner&&!imeShown)leaveSystemInput();});
        }
    }
    private void showKeyboard(boolean ime){
        Tab t=currentTab;
        if(t.ime==ime)return;
        if(ime){t.ime=true;t.chinese.start();}
        else t.stopIme();
        if(keyboard!=null)keyboard.setIme(ime);
        if(ime)t.changed();
    }

    private final Runnable hideZoom=()->{if(zoomBox!=null)zoomBox.setVisibility(View.GONE);};
    private void showZoom(int size){
        if(zoomBox==null)return;
        zoomLabel.setText(size+" sp");
        zoomBox.setVisibility(View.VISIBLE);
        root.removeCallbacks(hideZoom);root.postDelayed(hideZoom,2450);
    }
    private int gapValue(Gap kind){
        return settings.getInt(kind.key,kind.initial);
    }
    private void applyMargins(TerminalView display){
        display.setMarginsDp(gapValue(Gap.SIDE),gapValue(Gap.TOP),gapValue(Gap.BOTTOM));
    }
    private void applyKeyboardSpacing(){
        keyboard.setSpacing(gapValue(Gap.KEYBOARD),gapValue(Gap.LIFT));
    }
    private void safeArea(){
        Tab tab=currentTab;
        if(tab.hidden){
            tab.hidden=false;terminal();
        }
        sheet("安全区",true);
        shade.setBackgroundColor(0x20000000);
        add(sheetBody,text("拖动预览，设置会自动保存并应用到所有标签页。",13,DIM),-1,-2);
        gap(sheetBody,12);
        for(Gap kind:Gap.values())addMarginControl(kind);
        LinearLayout actions=row();
        add(actions,link("恢复默认",()->{
            SharedPreferences.Editor editor=settings.edit();
            for(Gap kind:Gap.values())editor.remove(kind.key);
            editor.apply();
            applyMargins(tab.display);
            applyKeyboardSpacing();
            safeArea();
        }),0,44,1);
        add(actions,link("终端清零",()->{
            settings.edit().putInt(Gap.TOP.key,0).putInt(Gap.BOTTOM.key,0).putInt(Gap.SIDE.key,0).apply();
            applyMargins(tab.display);
            safeArea();
        }),0,44,1);
        gap(actions,10);
        add(actions,button("完成",true,this::hideSheet),76,40);
        add(sheetBody,actions,-1,48);
    }
    private void addMarginControl(Gap kind){
        boolean keyboardGap=kind==Gap.KEYBOARD||kind==Gap.LIFT;
        String title=kind.title;
        int max=kind.max;
        int initial=gapValue(kind);
        LinearLayout head=row(),controls=row();
        TextView amount=code("",14,YELLOW);
        fill(head,text(title,15,FG));add(head,amount,-2,-1);
        add(sheetBody,head,-1,30);
        SeekBar slider=new SeekBar(this);
        slider.setContentDescription(title);
        slider.setMax(max);
        class Adjustment implements SeekBar.OnSeekBarChangeListener{
            void update(int input,boolean persist){
                boolean auto=kind==Gap.KEYBOARD&&input==KeyboardView.AUTO_GAP;
                int value=auto?keyboard.autoGapDp():Math.max(0,Math.min(max,input));
                slider.setProgress(value);
                amount.setText((auto?"自动  ·  ":"")+value+" dp");
                if(persist){
                    int gap=auto?KeyboardView.AUTO_GAP:value;
                    settings.edit().putInt(kind.key,gap).apply();
                    if(keyboardGap)applyKeyboardSpacing();
                    else applyMargins(currentTab.display);
                }
            }
            public void onProgressChanged(SeekBar bar,int value,boolean fromUser){if(fromUser)update(value,true);}
            public void onStartTrackingTouch(SeekBar bar){
                if(shade!=null)shade.setAlpha(.28f);
            }
            public void onStopTrackingTouch(SeekBar bar){
                if(shade!=null)shade.setAlpha(1f);
            }
        }
        Adjustment a=new Adjustment();
        slider.setOnSeekBarChangeListener(a);
        a.update(initial,false);
        add(controls,link("−",()->a.update(Math.max(0,slider.getProgress()-1),true)),44,46);
        fill(controls,slider);
        add(controls,link("+",()->a.update(slider.getProgress()+1,true)),44,46);
        if(kind==Gap.KEYBOARD)add(controls,link("自动",()->a.update(KeyboardView.AUTO_GAP,true)),59,46);
        add(sheetBody,controls,-1,48);
        gap(sheetBody,6);
    }
    private void menu(boolean fromOverflow){
        Tab t=currentTab;
        sheet("会话菜单",false);
        choice("close",RED,t.split==null?"关闭当前标签页":"关闭当前分屏",t.local?"结束本机 Shell":"断开连接  ·  "+t.label(),()->{
            if(t.local){
                if(!t.connected)removeTab(t);
                else confirm("关闭 Termux？","将结束此标签的本机 Shell，请先保存工作。","关闭",()->removeTab(t));
                return;
            }
            if(t.connected&&t.persistent){
                new AlertDialog.Builder(this).setTitle("关闭 "+t.label()+"？")
                    .setMessage("只断开本机会保留远端会话，其他设备可继续操作。结束远端会话会断开所有设备并终止此会话中的任务。")
                    .setPositiveButton("只断开本机",(d,w)->detach(t))
                    .setNeutralButton("结束远端会话",(d,w)->closeTab(t))
                    .setNegativeButton("取消",null).show();
            }else if(t.resumable)confirm("移除断开的标签页？","不会结束远端会话。可在「恢复会话」中重新查询。","移除",()->removeTab(t));
            else if(t.ended)removeTab(t);else confirm("关闭 "+t.label()+"？","此标签页对应的 SSH 连接将断开。","关闭",()->removeTab(t));
        });
        choice("split",BLUE,"上下分屏",null,()->splitPane(t,false));
        choice("split",BLUE,"左右分屏",null,()->splitPane(t,true));
        if(t.split!=null&&t.split.tree.panes.stream().allMatch(p->p.connected&&p.persistent&&!p.ending)){
            choice("restore",GREEN,"断开整组并保留会话",null,()->{
                if(t.split==null)return;
                for(Tab pane:t.split.tree.panes)disconnect(pane);
                selectVisibleTab();
                rememberTabs();syncService();home(false);
            });
        }
        if(!t.local&&t.remoteJump==null&&fromOverflow&&(t.legacy||(!t.resumable&&!t.persistent)))installChoice(find(id(t.host)));
        if(t.local)choice("term",BLUE,"本机 · Termux",t.state()+"  ·  "+t.cols+" × "+t.rows,this::termuxHelp);
        else choice("jump",GREEN,"连接详情",t.pathLabel()+" · "+t.state(),()->{
            sheet(t.label(),false);
            String target=t.remoteJump==null?userHost(t.host):t.remoteJump.selected.destination();
            add(sheetBody,code(target,14,FG),-1,38);
            JSONObject via=t.remoteJump==null&&t.host.optInt("jump")==0?null:t.firstHop;
            if(via!=null)add(sheetBody,code("↪ "+userHost(via),13,DIM),-1,30);
            String status=t.resumable?(via==null?"持久化 · 由服务器托管":"持久化 · 由跳板机托管"):t.mode;
            TextView statusText=text(status,14,t.resumable?GREEN:DIM);
            pad(statusText,0,6);add(sheetBody,statusText,-1,-2);
            if(t.legacy)add(sheetBody,text(t.relayState==RelayInstaller.State.SHARED?
                    "当前服务支持共享。更新至 1.3.1 后可按比例预览其他设备的画面。":
                    "请更新服务后查询和加入远端会话。",13,YELLOW),-1,-2);
            if(t.resumable){
                LinearLayout info=row();
                fill(info,code("ID   "+t.sessionKey.substring(0,8),14,FG));
                add(info,link("复制完整 ID",()->{
                    getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("Relay ID",t.sessionKey));
                    toast("已复制会话 ID");
                }),112,-1);
                add(sheetBody,info,-1,44);
            }
            add(sheetBody,route(t.label(),via),-1,90);
            add(sheetBody,text(t.state()+"   ·   "+t.cols+" × "+t.rows+(t.termType==null?"":"   ·   "+t.termType),14,t.color()),-1,34);
            gap(sheetBody,8);
            if(t.remoteJump==null)persistenceChoice(find(id(t.host)));
        });
        choice("term",YELLOW,"粘贴",null,()->t.pasteClipboard(false))
                .setOnLongClickListener(v->{hideSheet();t.pasteClipboard(true);return true;});
        choice("search",BLUE,"终端字号","JetBrains Mono NL   ·   "+t.display.font()+" sp",()->showZoom(t.display.font()));
        int gap=gapValue(Gap.KEYBOARD);
        String summary="左右 "+gapValue(Gap.SIDE)+"  ·  上 "+gapValue(Gap.TOP)+"  ·  下 "+gapValue(Gap.BOTTOM)
                +"  ·  键盘 "+(gap==KeyboardView.AUTO_GAP?"自动":gap+" dp");
        choice("inset",GREEN,"安全区",summary,this::safeArea);
        choice("term",DIM,t.hidden?"显示键盘":"收起键盘",null,()->{t.hidden=!t.hidden;terminal();});
        choice("key",YELLOW,"键盘与手势",null,this::keyboardHelp);
    }
    private void keyboardHelp(){
        sheet("键盘与手势",false);
        LinearLayout head=row();
        fill(head,heading("按键手感",15));
        add(head,text("点按试震，自动保存",13,DIM),-2,-1);
        add(sheetBody,head,-1,36);
        LinearLayout options=row();
        KeyHaptics.Feel[] feels=KeyHaptics.Feel.values();
        TextView[] buttons=new TextView[feels.length];
        TextView hapticPath=text("",13,DIM);
        Runnable highlight=()->{
            hapticPath.setText(haptics.description());
            for(KeyHaptics.Feel feel:feels){
                boolean on=haptics.current()==feel;
                TextView item=buttons[feel.ordinal()];
                item.setSelected(on);
                item.setTextColor(on?BLACK:FG);
                item.setBackground(rounded(on?YELLOW:0xff3b3a38,11));
            }
        };
        for(KeyHaptics.Feel feel:feels){
            if(options.getChildCount()>0)gap(options,7);
            String label=feel==KeyHaptics.Feel.NATIVE?feel.label:feel.label+"\n"+feel.duration+" ms";
            TextView item=text(label,14,FG);
            item.setGravity(Gravity.CENTER);
            buttons[feel.ordinal()]=item;
            action(item,()->{
                haptics.select(feel);
                haptics.press(item);
                highlight.run();
            });
            fill(options,item);
        }
        highlight.run();
        add(sheetBody,options,-1,54);
        gap(sheetBody,4);
        add(sheetBody,hapticPath,-1,26);
        gap(sheetBody,8);
        add(sheetBody,text("试敲区 · 不会向服务器发送内容",13,DIM),-1,26);
        LinearLayout keys=row();
        for(char letter:"ASDFJKL".toCharArray()){
            if(keys.getChildCount()>0)gap(keys,5);
            TextView key=code(String.valueOf(letter),18,FG);
            key.setGravity(Gravity.CENTER);
            key.setBackground(rounded(0xff3b3a38,7));
            key.setContentDescription("试敲 "+letter);
            action(key,()->{haptics.press(key);hapticPath.setText(haptics.description());});
            key.setOnTouchListener((v,event)->{
                switch(event.getActionMasked()){
                    case MotionEvent.ACTION_DOWN -> { v.setPressed(true); v.performClick(); }
                    case MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> v.setPressed(false);
                }
                return true;
            });
            fill(keys,key);
        }
        add(sheetBody,keys,-1,48);
        gap(sheetBody,22);line(sheetBody,0);gap(sheetBody,14);
        add(sheetBody,heading("快捷操作",15),-1,30);
        TextView tips=text("点按顶部＋连接当前服务器的新会话，长按＋选择服务器。\n上滑字母输入数字或符号。A、S、D、F 上滑依次输入 _、\\、{、}。M 上滑输入 |。X 上滑输入 ^。Shift 切换 TAB 右侧符号。Q 到 P 上滑始终输入数字。点空格右侧的「中/英」切换万象拼音和英文，长按可使用系统输入法和语音。中文模式下，空格左侧点按输入「，」，上滑输入「。」。组词时按空格选首项，按回车输入原始英文字母。\n按住字母、符号、空格或方向键可连续输入，松手即停。点按修饰键组合下一键，长按锁定。^B 发送 Ctrl+B。\n双指缩放终端，长按选取可见文字。",14,FG);
        tips.setLineSpacing(dp(4),1f);
        add(sheetBody,tips,-1,-2);
        gap(sheetBody,12);
        add(sheetBody,code(getString(R.string.app_name)+" "+BuildConfig.VERSION_NAME+" · libghostty-vt 1.1.0",12,DIM),-1,28);
    }
    @Override public void onBackPressed(){
        if(shade!=null){if(sheetBack!=null)sheetBack.run();else dismissSheet();return;}
        if(page.equals("editor")||search){home(picking);return;}
        if(page.equals("term")){
            if(systemInput!=null){leaveSystemInput();return;}
            if(currentTab.ime&&!currentTab.hidden){
                if(keyboard!=null&&keyboard.collapseCandidates())return;
                if(currentTab.chinese.composing())currentTab.chinese.key("Esc",false,false,false);
                else showKeyboard(false);
                return;
            }
            home(false);return;
        }
        if(picking){terminal();return;}
        moveTaskToBack(true);
    }
    @Override protected void onActivityResult(int code,int result,Intent data){
        super.onActivityResult(code,result,data);
        if(screenshots.result(code,result,data))return;
        if(code==IMPORT_JSON){
            if(result==RESULT_OK&&data!=null&&data.getData()!=null)readBackup(data.getData());
            return;
        }
        if(code==EXPORT_JSON){
            if(result==RESULT_OK&&data!=null&&data.getData()!=null)writeBackup(data.getData());
            return;
        }
        if(files.result(code,result,data))return;
        if(code==UpdatePanel.INSTALL_PERMISSION){updates.permissionResult();return;}
        prompts.result(code,result,data);
    }
    @Override void hideSheet(){
        if(recoveryBody!=null){directory.clear();checkSoon();}
        recoveryBody=null;
        expandedGroup=null;
        if(updates!=null)updates.dismiss();
        super.hideSheet();
    }
    @Override protected void onDestroy(){
        destroyed=true;root.removeCallbacks(checkSessions);directory.close();files.dismiss();updates.destroy();prompts.cancel();
        if(connectivity!=null)connectivity.unregisterNetworkCallback(networks);
        for(Tab t:openTabs)t.close();
        layoutWriter.shutdown();workers.shutdownNow();stopService(new Intent(this,SessionService.class));
        super.onDestroy();
    }
}
