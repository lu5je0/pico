package io.pico.android;

import android.app.*;
import android.os.*;
import android.content.*;
import android.graphics.*;
import android.graphics.drawable.*;
import android.text.*;
import android.view.*;
import android.widget.*;
import java.util.ArrayList;

import static android.view.ViewGroup.LayoutParams.*;

abstract class Ui extends Activity {
    static final int TAB_BAR_DP=34, TAB_FACE_DP=26;
    static final int TAB_BG=0xff2d2e33;
    static final int BG=0xff1e1e1d, SURFACE=0xff2b2b2a, FG=0xffefe1bf, DIM=0xffb7a996,
            YELLOW=0xfffcc73c, GREEN=0xff9dd08e, RED=0xfffe775c, BLUE=0xff94b3a8,
            SUBTLE=0xffa39586, LINE=0xff3b3b39, BLACK=0xff252525;
    Typeface mono;
    FrameLayout root;
    private final Paint statusPaint=new Paint();
    private int statusColor=BG;
    int dp(float v){return Math.round(getResources().getDisplayMetrics().density*v);}
    public void onCreate(Bundle b){
        super.onCreate(b);
        mono=Typeface.createFromAsset(getAssets(),"JetBrainsMonoNLNerdFontMono-Regular.ttf");
        root=new FrameLayout(this){
            @Override protected void onDraw(Canvas c){
                super.onDraw(c);
                if(getPaddingTop()>0){
                    statusPaint.setColor(statusColor);
                    c.drawRect(0,0,getWidth(),getPaddingTop(),statusPaint);
                }
            }
        };
        root.setWillNotDraw(false);
        root.setBackgroundColor(BG);
        if(Build.VERSION.SDK_INT>=29)getWindow().setStatusBarContrastEnforced(false);
        if(Build.VERSION.SDK_INT>=30){
            getWindow().setStatusBarColor(Color.TRANSPARENT);
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((v,wi)->{
                Insets i=wi.getInsets(WindowInsets.Type.systemBars()|WindowInsets.Type.ime()|WindowInsets.Type.displayCutout());
                int gesture=wi.getInsets(WindowInsets.Type.mandatorySystemGestures()).bottom;
                v.setPadding(i.left,i.top,i.right,Math.max(i.bottom,gesture));
                imeVisibility(wi.isVisible(WindowInsets.Type.ime()));
                return WindowInsets.CONSUMED;
            });
        }
        setContentView(root);
    }
    void imeVisibility(boolean visible){}
    void statusArea(boolean terminal,boolean hidden){
        statusColor=terminal?TAB_BG:BG;
        root.invalidate();
        Window window=getWindow();
        if(Build.VERSION.SDK_INT>=30){
            WindowInsetsController bars=window.getInsetsController();
            if(bars==null)return;
            if(terminal&&hidden){
                bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                bars.hide(WindowInsets.Type.statusBars());
            }else bars.show(WindowInsets.Type.statusBars());
        }else{
            window.setStatusBarColor(statusColor);
            if(terminal&&hidden)window.addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
            else window.clearFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
        }
    }
    LinearLayout layout(boolean vertical){
        LinearLayout l=new LinearLayout(this);
        l.setOrientation(vertical?LinearLayout.VERTICAL:LinearLayout.HORIZONTAL);
        if(!vertical)l.setGravity(Gravity.CENTER_VERTICAL);
        return l;
    }
    LinearLayout col(){return layout(true);}
    LinearLayout row(){return layout(false);}
    void pad(View v,int x,int y){v.setPadding(dp(x),dp(y),dp(x),dp(y));}
    void add(LinearLayout p, View v,int w,int h,float weight){
        p.addView(v,new LinearLayout.LayoutParams(w>0?dp(w):w,h>0?dp(h):h,weight));
    }
    void add(LinearLayout p, View v,int w,int h){add(p,v,w,h,0);}
    void gap(LinearLayout p,int size){
        boolean vert=p.getOrientation()==1;add(p,new Space(this),vert?-1:size,vert?size:-1);
    }
    void fill(LinearLayout p,View v){
        boolean vert=p.getOrientation()==1; add(p,v,vert?-1:0,vert?0:-1,1);
    }
    void line(LinearLayout p,int left){
        View v=new View(this);v.setBackgroundColor(LINE);
        LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(-1,Math.max(1,dp(.7f)));lp.leftMargin=dp(left);p.addView(v,lp);
    }
    GradientDrawable rounded(int color,int radius){
        GradientDrawable d=new GradientDrawable();d.setColor(color);d.setCornerRadius(dp(radius));return d;
    }
    LinearLayout card(){
        LinearLayout l=col();l.setBackground(rounded(SURFACE,18));l.setClipToOutline(true);return l;
    }
    TextView text(String value,float size,int color){
        TextView v=new TextView(this);v.setText(value);v.setTextSize(size);v.setTextColor(color);
        v.setGravity(Gravity.CENTER_VERTICAL);v.setIncludeFontPadding(false);return v;
    }
    TextView name(String s,float size,int color){
        TextView v=text(s,size,color);v.setSingleLine(true);v.setEllipsize(TextUtils.TruncateAt.END);return v;
    }
    TextView code(String s,float size,int color){
        TextView v=name(s,size,color);v.setTypeface(mono);v.setFontFeatureSettings("'liga' 0, 'calt' 0");return v;
    }
    TextView heading(String s,int size){
        TextView v=name(s,size,FG);v.setTypeface(Typeface.DEFAULT_BOLD);return v;
    }
    void action(View v,Runnable r){
        v.setOnClickListener(ignored->r.run());
        v.setForeground(new RippleDrawable(android.content.res.ColorStateList.valueOf(0x26ffffff),null,rounded(0xffffffff,12)));
    }
    TextView button(String s,boolean bright,Runnable r){
        TextView b=text(s,16,bright?BLACK:YELLOW);
        b.setGravity(Gravity.CENTER);b.setTypeface(Typeface.DEFAULT_BOLD);
        b.setBackground(rounded(bright?YELLOW:0xff393526,14));action(b,r);return b;
    }
    TextView link(String s,Runnable r){
        TextView t=text(s,15,YELLOW);pad(t,9,0);t.setGravity(Gravity.CENTER);action(t,r);return t;
    }
    View icon(String id,String desc,int color,Runnable r){
        View view=new Glyph(id,color);view.setContentDescription(desc);
        if(r!=null)action(view,r);return view;
    }
    class Glyph extends View {
        final String id;final Paint pen=new Paint(Paint.ANTI_ALIAS_FLAG);
        Glyph(String id,int color){
            super(Ui.this);this.id=id;pen.setColor(color);pen.setStyle(Paint.Style.STROKE);
            pen.setStrokeWidth(1.8f);pen.setStrokeCap(Paint.Cap.ROUND);pen.setStrokeJoin(Paint.Join.ROUND);
        }
        void path(Canvas c,float...p){
            Path q=new Path();q.moveTo(p[0],p[1]);for(int i=2;i<p.length;i+=2)q.lineTo(p[i],p[i+1]);c.drawPath(q,pen);
        }
        protected void onDraw(Canvas c){
            float size=Math.min(Math.min(getWidth(),getHeight())*.67f,dp(22));
            c.translate(getWidth()/2f-size/2,getHeight()/2f-size/2);c.scale(size/24,size/24);
            switch(id){
                case "plus": path(c,4,12,20,12);path(c,12,4,12,20);break;
                case "more": for(int y=5;y<=19;y+=7)c.drawCircle(12,y,.9f,pen);break;
                case "update": c.drawCircle(12,12,9.5f,pen);path(c,12,17,12,7);path(c,8,11,12,7,16,11);break;
                case "check": c.drawCircle(12,12,9.5f,pen);path(c,7,12,11,16,17,9);break;
                case "back": path(c,20,12,4,12);path(c,11,5,4,12,11,19);break;
                case "search": c.drawCircle(10,10,7.2f,pen);path(c,16,16,21,21);break;
                case "restore": c.drawArc(3,3,21,21,202,298,false,pen);
                    path(c,3,4,3,9,8,9);path(c,12,7,12,12,15.5f,14);break;
                case "jump": path(c,3,5,16,5);c.drawArc(12,5,20,12,-90,180,false,pen);
                    path(c,16,12,8,12);c.drawArc(4,12,12,19,90,180,false,pen);path(c,8,19,21,19);path(c,17,15,21,19,17,23);break;
                case "split":c.drawRoundRect(2,4,22,20,3,3,pen);path(c,12,4,12,20);break;
                case "server": for(int y:new int[]{3,14}){c.drawRoundRect(3,y,21,y+7,2,2,pen);c.drawPoint(7,y+3,pen);}break;
                case "copy": c.drawRoundRect(8,8,21,21,2,2,pen);path(c,5,16,3,16,3,3,16,3,16,5);break;
                case "inset": path(c,3,20,21,20);path(c,12,3,12,15);path(c,8,7,12,3,16,7);path(c,8,11,12,15,16,11);break;
                case "status": c.drawRoundRect(2,4,22,20,2,2,pen);path(c,2,9,22,9);break;
                case "key": c.drawCircle(15,8.5f,6,pen);path(c,10,12,3,19,3,22,7,22,7,19,10,19,10,17,13,14);c.drawPoint(17,7,pen);break;
                case "go": path(c,5,19,19,5);path(c,6,5,19,5,19,18);break;
                case "backup": path(c,3,8,19,8);path(c,15,4,19,8,15,12);path(c,21,16,5,16);path(c,9,12,5,16,9,20);break;
                case "export": path(c,4,14,4,20,20,20,20,14);path(c,12,15,12,3);path(c,7,8,12,3,17,8);break;
                case "import": path(c,4,14,4,20,20,20,20,14);path(c,12,3,12,15);path(c,7,10,12,15,17,10);break;
                case "chev":path(c,9,6,15,12,9,18);break;
                case "phone":c.drawRoundRect(6,2,18,22,2,2,pen);path(c,11,19,13,19);break;
                case "close":path(c,6,6,18,18);path(c,6,18,18,6);break;
                default:c.drawRoundRect(2,4,22,20,3,3,pen);path(c,6,9,9,12,6,15);path(c,13,15,17,15);
            }
        }
    }
    View badge(String id,int color){
        View v=icon(id,null,color,null);
        int r=Color.red(color),g=Color.green(color),b=Color.blue(color);
        v.setBackground(rounded(Color.rgb(34+r/9,34+g/9,34+b/9),12));return v;
    }
    LinearLayout option(String symbol,int color,String label,String details,Runnable tap){
        LinearLayout l=row();pad(l,14,0);add(l,badge(symbol,color),39,39);gap(l,12);
        LinearLayout info=col();info.setGravity(Gravity.CENTER_VERTICAL);fill(l,info);
        add(info,name(label,16,FG),-1,24);
        if(details!=null&&!details.isEmpty())add(info,name(details,12,DIM),-1,21);
        add(l,icon("chev",null,SUBTLE,null),22,32);action(l,tap);return l;
    }
    ScrollView scroller(View content){
        ScrollView s=new ScrollView(this);s.setVerticalScrollBarEnabled(false);s.addView(content,new ScrollView.LayoutParams(-1,-2));return s;
    }
    void toast(String s){Toast.makeText(this,s,Toast.LENGTH_SHORT).show();}
    void confirm(String title,String msg,String yes,Runnable accept){
        new AlertDialog.Builder(this).setTitle(title).setMessage(msg)
            .setPositiveButton(yes,(d,w)->accept.run()).setNegativeButton("取消",null).show();
    }
    EditText input(String value,String hint){
        EditText e=new EditText(this);e.setHint(hint);e.setText(value);e.setTextSize(16);e.setTypeface(mono);e.setSingleLine();
        e.setBackground(null);e.setTextColor(FG);e.setHintTextColor(SUBTLE);e.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        e.setPadding(0,0,0,0);return e;
    }
    void label(LinearLayout page,String name){
        gap(page,16);add(page,text(name,14,DIM),-1,23);gap(page,7);
    }
    static void enter(View view,int travelDp,int duration){
        if(!android.animation.ValueAnimator.areAnimatorsEnabled())return;
        view.animate().cancel();
        view.setAlpha(0f);view.setTranslationY(view.getResources().getDisplayMetrics().density*travelDp);
        view.animate().alpha(1).translationY(0).setDuration(duration)
            .setInterpolator(new android.view.animation.PathInterpolator(.2f,0f,0f,1f)).start();
    }
    void dismissSheet(){
        if(shade==null||!android.animation.ValueAnimator.areAnimatorsEnabled()){hideSheet();return;}
        View target=shade;
        View content=((FrameLayout)target).getChildAt(0);
        boolean top=(((FrameLayout.LayoutParams)content.getLayoutParams()).gravity&Gravity.VERTICAL_GRAVITY_MASK)==Gravity.TOP;
        content.animate().translationY(dp(top?-20:20)).alpha(0).setDuration(130).start();
        target.animate().alpha(0).setDuration(130).withEndAction(()->{if(shade==target)hideSheet();}).start();
    }
    LinearLayout sheetBody;
    View shade;
    Runnable sheetBack;
    void hideSheet(){if(shade!=null)root.removeView(shade);shade=null;sheetBody=null;sheetBack=null;}
    void sheet(String title,boolean top){sheet(title,top,null);}
    void sheet(String title,boolean top,Runnable back){
        hideSheet();
        sheetBack=back;
        FrameLayout dim=new FrameLayout(this);shade=dim;
        dim.setOnClickListener(v->dismissSheet());dim.setBackgroundColor(0x99000000);
        FrameLayout.LayoutParams cover=new FrameLayout.LayoutParams(-1,-1);cover.topMargin=top?dp(TAB_BAR_DP):0;
        root.addView(dim,cover);
        sheetBody=col();pad(sheetBody,15,12);
        LinearLayout bar=row();
        if(back!=null)add(bar,icon("back","返回",FG,back),42,42);else gap(bar,4);
        fill(bar,heading(title,17));add(bar,icon("close","关闭",DIM,this::dismissSheet),42,42);
        add(sheetBody,bar,-1,44);gap(sheetBody,6);
        ScrollView content=scroller(sheetBody);
        content.setBackground(rounded(0xff292927,21));content.setClipToOutline(true);content.setClickable(true);
        FrameLayout.LayoutParams lp=new FrameLayout.LayoutParams(-1,-2,top?Gravity.TOP:Gravity.BOTTOM);
        if(top)lp.setMargins(dp(10),dp(3),dp(10),dp(8));
        dim.addView(content,lp);
        enter(content,top?-22:22,170);
        enter(dim,0,150);
    }
    void choice(String sym,int color,String label,String desc,Runnable tap){
        LinearLayout option=option(sym,color,label,desc,()->{hideSheet();tap.run();});
        option.setBackground(rounded(0xff333330,12));
        add(sheetBody,option,-1,desc==null?54:66);gap(sheetBody,5);
    }
    class Waves extends View {
        final Paint p=new Paint(Paint.ANTI_ALIAS_FLAG);
        final ArrayList<Path> lines=new ArrayList<>();
        Waves(){super(Ui.this);p.setColor(YELLOW);p.setStrokeWidth(dp(.75f));p.setStyle(Paint.Style.STROKE);}
        protected void onSizeChanged(int w,int h,int oldw,int oldh){
            lines.clear();
            for(int i=0;i<34;i++){
                Path path=new Path();
                for(int x=0;x<225;x+=2){
                    double y=156+i*2.38-(58-i*.87)*Math.exp(-Math.pow(x-72-i*.84,2)/1200)
                       -(97-i*1.5)*Math.exp(-Math.pow(x-190+i*.25,2)/3320)+9*Math.sin(.046*x+i*.18);
                    float a=w+(x-216)*h/154f,b=(float)y*h/154f;
                    if(x==0)path.moveTo(a,b);else path.lineTo(a,b);
                }
                lines.add(path);
            }
        }
        protected void onDraw(Canvas c){int i=0;for(Path line:lines){p.setAlpha(171-i++*3);c.drawPath(line,p);}}
    }
}
