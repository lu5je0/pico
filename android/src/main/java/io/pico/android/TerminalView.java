package io.pico.android;

import android.content.Context;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.graphics.*;
import android.text.*;
import android.view.*;
import android.view.inputmethod.*;
import android.widget.FrameLayout;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/** The native UI retains gestures, SSH input and IME overlays. GPUI paints the VT surface. */
final class TerminalView extends FrameLayout {
    private GpuiGrid gpu;
    private boolean history;
    private volatile boolean attached;
    private volatile boolean clipboardFocus;
    private final java.util.concurrent.atomic.AtomicBoolean queued=new java.util.concurrent.atomic.AtomicBoolean();
    private final Runnable refresh=this::present;
    private final Runnable animation=this::requestFrame;
    static final int MIN_SP=6, MAX_SP=30, DEFAULT_SP=11;
    static final int DEFAULT_SIDE_DP=1, MAX_SIDE_DP=24;
    static final int DEFAULT_VERTICAL_DP=6, MAX_VERTICAL_DP=48;
    private static final int MAX_ROWS=RelayViewport.MAX_ROWS;
    interface Callbacks {
        void userInput();
        void send(byte[] bytes);
        void typed(String name,boolean ctrl,boolean alt,boolean shift);
        void size(int cols,int rows,int width,int height);
        void viewportChanged();
        void titleChanged(String title);
        void zoom(int value);
        void copyScreen(String text);
    }
    private final Callbacks out;
    private final Vt vt=new Vt();
    private final KittyGraphics images=new KittyGraphics();
    private final Paint ink=new Paint(Paint.ANTI_ALIAS_FLAG|Paint.SUBPIXEL_TEXT_FLAG);
    private final Typeface mono;
    private final ScaleGestureDetector scale;
    private final GestureDetector swipe;
    private int sideDp=DEFAULT_SIDE_DP,topDp=DEFAULT_VERTICAL_DP,bottomDp=DEFAULT_VERTICAL_DP;
    private int cols=80,rows=24,minRowHeight,side;
    private float cellWidth=1,cellHeight=1,advance;
    // Local SSH geometry is independent of the mirrored VT. Geometry changes
    // and the corresponding native frame snapshot are synchronized on vt.
    private int localCols=80,localRows=24,viewCols=80,viewRows=24,contentWidth,contentHeight,contentTop;
    private float localWidth=1,localHeight=1,viewScale=1,viewLeft;
    private int virtualWidth;
    private boolean layoutDirty=true;
    private volatile boolean preview;
    private final int[] rowY=new int[MAX_ROWS+1];
    private int[] cells=new int[4+80*24*5];
    private int font=DEFAULT_SP;
    private float scaleSize,scrollPx;
    private boolean pinched;
    private String composing="";
    private volatile boolean stopped;

    TerminalView(Context ctx,Typeface mono,Callbacks out){
        super(ctx);this.out=out;this.mono=mono;
        setBackgroundColor(Ui.BLACK);
        setFocusableInTouchMode(true);setFocusable(true);
        setImportantForAutofill(IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        metrics();
        scale=new ScaleGestureDetector(ctx,new ScaleGestureDetector.SimpleOnScaleGestureListener(){
            public boolean onScaleBegin(ScaleGestureDetector d){scaleSize=font;pinched=true;return true;}
            public boolean onScale(ScaleGestureDetector d){
                scaleSize=Math.max(MIN_SP,Math.min(MAX_SP,scaleSize*d.getScaleFactor()));
                if(font!=Math.round(scaleSize))setFont(Math.round(scaleSize));
                return true;
            }
        });
        scale.setQuickScaleEnabled(false);
        swipe=new GestureDetector(ctx,new GestureDetector.SimpleOnGestureListener(){
            public boolean onDown(MotionEvent e){scrollPx=0;return true;}
            public boolean onSingleTapUp(MotionEvent e){
                if(!pinched&&(vt.mode(1000)||vt.mode(1002)||vt.mode(1003))){
                    int c=mouseColumn(e.getX());
                    int r=mouseRow(e.getY());
                    if(vt.mode(1016)){
                        c=mousePixel(e.getX()-viewLeft,cellWidth,cols);
                        r=mousePixel(e.getY()-rowY[0],cellHeight,rows);
                    }
                    if(vt.mode(1006)||vt.mode(1016))send("\033[<0;"+c+";"+r+"M\033[<0;"+c+";"+r+"m");
                    else {
                        String pos=""+(char)(Math.min(95,c)+32)+(char)(Math.min(95,r)+32);
                        send("\033[M "+pos+"\033[M#"+pos);
                    }
                }
                performClick();return true;
            }
            public void onLongPress(MotionEvent e){
                if(!pinched){performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);out.copyScreen(visibleText());}
            }
            public boolean onScroll(MotionEvent e1,MotionEvent e2,float x,float y){
                if(pinched||e2.getPointerCount()!=1)return false;
                scrollPx-=y/viewScale;
                int delta=(int)(scrollPx/cellHeight);
                if(delta==0)return true;
                scrollPx-=delta*cellHeight;
                if(vt.mode(1000)||vt.mode(1002)||vt.mode(1003)){
                    int c=mouseColumn(e2.getX());
                    int r=mouseRow(e2.getY());
                    boolean pixels=vt.mode(1016);
                    if(pixels){
                        c=mousePixel(e2.getX()-viewLeft,cellWidth,cols);
                        r=mousePixel(e2.getY()-rowY[0],cellHeight,rows);
                    }
                    int wheel=delta>0?64:65;
                    String event=(pixels||vt.mode(1006))?"\033[<"+wheel+";"+c+";"+r+"M":
                        "\033[M"+(char)(wheel+32)+(char)(Math.min(95,c)+32)+(char)(Math.min(95,r)+32);
                    for(int k=0;k<Math.min(Math.abs(delta),8);k++)send(event);
                }else if(vt.mode(1049)||vt.mode(47)){
                    for(int k=0;k<Math.min(Math.abs(delta),8);k++)key(delta>0?"ArrowUp":"ArrowDown",false,false,false);
                }else{history=true;vt.scroll(delta);requestFrame();}
                return true;
            }
        });
    }
    // Constructing GLSurfaceView starts its GL thread, even without a surface.
    private boolean checkedGpu;
    private void attachRenderer(){
        if(checkedGpu)return;
        checkedGpu=true;
        Context ctx=getContext();
        android.app.ActivityManager manager=ctx.getSystemService(android.app.ActivityManager.class);
        if(manager!=null && manager.getDeviceConfigurationInfo().reqGlEsVersion<0x30000){
            renderError("终端需要 OpenGL ES 3.0，请检查设备的图形支持。");
            return;
        }
        try {
            gpu=new GpuiGrid(ctx,mono,()->renderError("GPUI 终端绘制失败，请查看设备日志。"));
            addView(gpu,new FrameLayout.LayoutParams(-1,-1));
        } catch(LinkageError | RuntimeException error){
            android.util.Log.e("pico-gpui","GPU host unavailable",error);
            renderError("GPUI 终端初始化失败，请检查安装包和图形驱动。");
        }
    }
    private void renderError(String message){
        if(gpu!=null){removeView(gpu);gpu=null;}
        android.widget.TextView error=new android.widget.TextView(getContext());
        error.setText(message);
        error.setTextColor(0xffecdbb2);
        error.setGravity(Gravity.CENTER);
        error.setPadding(dp(16),0,dp(16),0);
        addView(error,new FrameLayout.LayoutParams(-1,-1));
    }
    private int dp(int n){return Math.round(n*getResources().getDisplayMetrics().density);}
    int font(){return font;}
    void setMarginsDp(int sideDp,int topDp,int bottomDp){
        sideDp=Math.max(0,Math.min(MAX_SIDE_DP,sideDp));
        topDp=Math.max(0,Math.min(MAX_VERTICAL_DP,topDp));
        bottomDp=Math.max(0,Math.min(MAX_VERTICAL_DP,bottomDp));
        if(this.sideDp==sideDp&&this.topDp==topDp&&this.bottomDp==bottomDp)return;
        this.sideDp=sideDp;this.topDp=topDp;this.bottomDp=bottomDp;
        fit();
    }
    private int mouseColumn(float x){
        return Math.min(cols,1+(int)(Math.max(0,x-viewLeft)/viewScale/cellWidth));
    }
    private int mousePixel(float distance,float cell,int count){
        int pitch=Math.max(1,Math.round(cell));
        return Math.min(count*pitch,1+(int)(Math.max(0,distance)/viewScale*pitch/cell));
    }
    private int mouseRow(float y){
        int i=Arrays.binarySearch(rowY,0,rows+1,rowY[0]+(int)((y-rowY[0])/viewScale));
        return Math.max(1,Math.min(rows,i>=0?i+1:-i-1));
    }
    void setFont(int sp){
        applyFont(sp);
        out.zoom(font);
    }
    void applyFont(int sp){
        int value=Math.max(MIN_SP,Math.min(sp,MAX_SP));
        if(font==value)return;
        font=value;metrics();fit();
    }
    private void metrics(){
        ink.setTypeface(mono);ink.setFakeBoldText(false);ink.setFontFeatureSettings("'liga' 0, 'calt' 0");
        ink.setTextSize(android.util.TypedValue.applyDimension(android.util.TypedValue.COMPLEX_UNIT_SP,font,getResources().getDisplayMetrics()));
        advance=Math.max(1f,ink.measureText("M"));
        Paint.FontMetricsInt fm=ink.getFontMetricsInt();
        minRowHeight=Math.max(1,Math.max(fm.descent-fm.ascent,Math.round(ink.getTextSize()*1.39f)));
    }
    @Override protected void onSizeChanged(int w,int h,int oldw,int oldh){fit();}
    private void fit(){
        if(getWidth()<=0||getHeight()<=0)return;
        // Temporary resizes (e.g. the IME) may leave less space than the saved margins.
        // Preserve their ratio while keeping room for at least one line, without changing preferences.
        side=Math.min(dp(sideDp),Math.max(0,(getWidth()-(int)Math.ceil(2*advance))/2));
        int width=getWidth()-2*side;
        int top=dp(topDp),total=top+dp(bottomDp);
        int padding=Math.min(total,Math.max(0,getHeight()-minRowHeight));
        if(padding<total)top=Math.round((float)top*padding/total);
        int height=getHeight()-padding;
        synchronized(vt){
            contentTop=top;contentWidth=width;contentHeight=height;
            localCols=Math.max(2,Math.min(RelayViewport.MAX_COLS,(int)(width/advance)));
            localRows=Math.max(1,Math.min(MAX_ROWS,height/minRowHeight));
            localWidth=(float)width/localCols;
            localHeight=(float)height/localRows;
            // A resize from a real layout change always describes this phone.
            // Incoming remote dimensions must never feed back into this call.
            out.size(localCols,localRows,localCols*Math.max(1,Math.round(localWidth)),
                    localRows*Math.max(1,Math.round(localHeight)));
            resizeVt(preview?viewCols:localCols,preview?viewRows:localRows);
            updateGrid();
        }
        requestFrame();
    }
    private void resizeVt(int c,int r){
        viewCols=c;viewRows=r;layoutDirty=true;
        vt.size(c,r,Math.max(1,Math.round(localWidth)),Math.max(1,Math.round(localHeight)));
        byte[] report=vt.write(null);
        if(!preview&&report!=null&&report.length!=0)out.send(report);
    }
    // Only the UI thread mutates layout buffers, and they remain stable while
    // drawing even if the SSH reader receives another viewport notification.
    private void updateGrid(){
        if(!layoutDirty||contentWidth<=0||contentHeight<=0)return;
        layoutDirty=false;
        cols=viewCols;rows=viewRows;
        virtualWidth=Math.max(1,Math.round(cols*localWidth));
        int height=Math.max(1,Math.round(rows*localHeight));
        cellWidth=(float)virtualWidth/cols;
        cellHeight=(float)height/rows;
        viewScale=RelayViewport.fit(contentWidth,contentHeight,virtualWidth,height);
        viewLeft=side+Math.max(0,(contentWidth-virtualWidth*viewScale)/2);
        for(int i=0;i<=rows;i++)rowY[i]=contentTop+(i*height+rows/2)/rows;
        if(cells.length<4+cols*rows*5)cells=new int[4+cols*rows*5];
    }
    boolean previewing(){return preview;}
    void remoteSize(int c,int r,boolean owner){
        if(c<1||c>RelayViewport.MAX_COLS||r<1||r>MAX_ROWS)return;
        synchronized(vt){
            if(stopped)return;
            boolean changed=preview==owner;
            preview=!owner;
            if(viewCols!=c||viewRows!=r)resizeVt(c,r);
            if(changed)post(out::viewportChanged);
        }
        requestFrame();
    }
    String remoteDirectory(){
        byte[] raw=vt.cwd();
        if(raw==null||raw.length==0)return null;
        String value=new String(raw,StandardCharsets.UTF_8);
        return Arrays.equals(value.getBytes(StandardCharsets.UTF_8),raw)?value:null;
    }
    void feed(byte[] bytes){
        synchronized(vt){
            if(stopped)return;
            byte[] response=vt.write(bytes,canUseClipboard()?this:null);
            byte[] title=vt.takeTitle();
            if(title!=null)out.titleChanged(new String(title,StandardCharsets.UTF_8));
            if(!preview&&response!=null&&response.length!=0)out.send(response);
        }
        requestFrame();
    }
    void dispose(){stopped=true;images.clear();vt.close();}
    // Synchronous libghostty callbacks run on the PTY reader. Never wait
    // for the UI thread while holding the VT lock, or dereference clip URIs.
    private boolean canUseClipboard(){
        return attached && clipboardFocus && !preview && !stopped;
    }
    private byte[] readClipboard(){
        if(!canUseClipboard())return null;
        try{
            ClipData clip=getContext().getSystemService(ClipboardManager.class).getPrimaryClip();
            if(clip==null||clip.getItemCount()==0)return null;
            CharSequence text=clip.getItemAt(0).getText();
            if(text==null||text.length()>512*1024||!canUseClipboard())return null;
            return text.toString().getBytes(StandardCharsets.UTF_8);
        }catch(RuntimeException denied){return null;}
    }
    private boolean writeClipboard(byte[] bytes){
        if(!canUseClipboard())return false;
        try{
            ClipboardManager clipboard=getContext().getSystemService(ClipboardManager.class);
            if(bytes.length==0&&android.os.Build.VERSION.SDK_INT>=28)clipboard.clearPrimaryClip();
            else clipboard.setPrimaryClip(ClipData.newPlainText("pico",new String(bytes,StandardCharsets.UTF_8)));
            return true;
        }catch(RuntimeException denied){return false;}
    }
    private void updateClipboardFocus(){
        clipboardFocus=hasWindowFocus()&&isFocused()&&isShown()&&getWindowVisibility()==VISIBLE;
    }
    @Override protected void onFocusChanged(boolean focused,int direction,Rect previous){
        super.onFocusChanged(focused,direction,previous);
        updateClipboardFocus();
    }
    @Override public void onWindowFocusChanged(boolean focused){
        super.onWindowFocusChanged(focused);
        updateClipboardFocus();
    }
    @Override public void onVisibilityAggregated(boolean visible){
        super.onVisibilityAggregated(visible);
        updateClipboardFocus();
    }
    @Override protected void onAttachedToWindow(){
        super.onAttachedToWindow();
        attachRenderer();
        attached=true;
        updateClipboardFocus();
        requestFrame();
    }
    @Override protected void onDetachedFromWindow(){
        attached=false;
        clipboardFocus=false;
        removeCallbacks(refresh);
        removeCallbacks(animation);
        queued.set(false);
        images.clear();
        super.onDetachedFromWindow();
    }
    // Collapse a burst of PTY packets into the latest snapshot. Do not dirty
    // the Android window (and keyboard) for a change to the GL surface.
    private void requestFrame(){
        if(attached && !stopped && queued.compareAndSet(false,true))postOnAnimation(refresh);
    }
    private void present(){
        queued.set(false);
        if(!attached||stopped||getWidth()==0||getHeight()==0)return;
        if(gpu==null)return;
        int[] extras;
        synchronized(vt){
            updateGrid();
            if(!vt.frame(cells,images))return;
            extras=vt.extraCursors();
        }
        removeCallbacks(animation);
        if(images.delay>0)postDelayed(animation,images.delay);
        int stroke=Math.max(1,Math.round(dp(2)*viewScale));
        gpu.submit(cells,cols,rows,viewLeft,rowY[0],cellWidth*viewScale,cellHeight*viewScale,
            ink.getTextSize()*viewScale,stroke,beamWidth(),composing,images,extras);
    }
    private int beamWidth(){
        // A 3 px beam in the desktop's 18 px cell. Scale down for narrow
        // mobile grids and shared previews, capped at the desktop 1.5 pt.
        float limit=1.5f*getResources().getDisplayMetrics().density;
        return Math.max(1,Math.round(Math.min(cellWidth/6f,limit)*viewScale));
    }
    void reset(){
        synchronized(vt){
            if(stopped)return;
            preview=false;
            vt.write(new byte[]{27,'c'});
            out.titleChanged("");
            if(viewCols!=localCols||viewRows!=localRows)resizeVt(localCols,localRows);
        }
        requestFrame();
    }
    private void send(String str){
        if(str.isEmpty())return;
        if(history){
            vt.scroll(-999999);
            history=false;
            requestFrame();
        }
        if(!str.isEmpty())out.userInput();
        out.send(str.getBytes(StandardCharsets.UTF_8));
    }
    void paste(String value){
        if(vt.mode(2004))send("\033[200~"+value.replace("\033","")+"\033[201~");
        else send(value.replace("\r\n","\n").replace('\n','\r'));
    }
    void key(String name,boolean ctrl,boolean alt,boolean shift){
        String s;
        int mod=1+(shift?1:0)+(alt?2:0)+(ctrl?4:0);
        switch(name){
            case "Ctrl+B": send("\002");return;
            case "ArrowUp":case "ArrowLeft":case "ArrowDown":case "ArrowRight":
            case "Home":case "End":
                char key=name.equals("ArrowUp")?'A':name.equals("ArrowDown")?'B':name.equals("ArrowRight")?'C':
                         name.equals("ArrowLeft")?'D':name.equals("Home")?'H':'F';
                send((mod==1?(vt.mode(1)?"\033O":"\033["):"\033[1;"+mod)+key);return;
            case "PageUp":case "PageDown":case "Delete":case "Insert":
                int n=name.equals("PageUp")?5:name.equals("PageDown")?6:name.equals("Delete")?3:2;
                send("\033["+n+(mod==1?"":";"+mod)+"~");return;
            case "Esc":s="\033";break;
            case "Tab":s=shift?"\033[Z":"\t";break;
            case "Enter":s="\r";break;
            case "Backspace":s=ctrl?"\b":"\177";break;
            case "Space":s=ctrl?"\000":" ";break;
            default:
                if(name.length()!=1){send(name);return;}
                char c=name.charAt(0);
                int i="1234567890-=[]\\;',./:".indexOf(c);
                if(shift)c=i<0?Character.toUpperCase(c):"!@#$%^&*()_+{}|:\"<>?;".charAt(i);
                if(ctrl){
                    char u=Character.toUpperCase(c);
                    if(u>='@'&&u<='_')c=(char)(u&31);
                    else if(u=='?'||u=='8')c=127;
                    else if(u=='2'||u==' ')c=0;
                    else if(u>='3'&&u<='7')c=(char)(u-'3'+27);
                    else if(u=='/')c=31;
                    else if(u=='}')c=29;
                }
                s=Character.toString(c);
        }
        send(alt?"\033"+s:s);
    }

    String visibleText(){
        StringBuilder result=new StringBuilder();
        synchronized(vt){updateGrid();vt.frame(cells);}
        for(int row=0;row<rows;row++){
            int start=result.length();
            for(int col=0;col<cols;col++){
                int i=4+(row*cols+col)*5;
                if((cells[i+3]&16)!=0)continue;
                result.appendCodePoint(cells[i]>0?cells[i]:32);
                if(cells[i+4]>0)result.appendCodePoint(cells[i+4]);
            }
            while(result.length()>start&&result.charAt(result.length()-1)==' ')result.setLength(result.length()-1);
            result.append('\n');
        }
        return result.toString().trim();
    }
    @Override public boolean onTouchEvent(MotionEvent e){
        if(e.getActionMasked()==MotionEvent.ACTION_DOWN)pinched=false;
        if(e.getPointerCount()>1)pinched=true;
        scale.onTouchEvent(e);swipe.onTouchEvent(e);return true;
    }
    @Override public boolean performClick(){super.performClick();return true;}
    private boolean systemIme;
    private TerminalInput input;
    void useSystemIme(boolean enable){
        systemIme=enable;
        if(input!=null){input.detach();input=null;}
        if(isAttachedToWindow())getContext().getSystemService(InputMethodManager.class).restartInput(this);
    }
    @Override public boolean onCheckIsTextEditor(){return systemIme;}
    @Override public InputConnection onCreateInputConnection(EditorInfo info){
        if(!systemIme||stopped)return null;
        if(input!=null)input.detach();
        input=new TerminalInput(this,info);
        return input;
    }
    void preedit(String value){if(!composing.equals(value)){composing=value;requestFrame();}}
    void commit(String text){send(text);}
    @Override public boolean onKeyDown(int code,KeyEvent e){
        String name;
        switch(code){
            case KeyEvent.KEYCODE_DEL:name="Backspace";break;
            case KeyEvent.KEYCODE_SPACE:name="Space";break;
            case KeyEvent.KEYCODE_FORWARD_DEL:name="Delete";break;
            case KeyEvent.KEYCODE_ENTER:case KeyEvent.KEYCODE_NUMPAD_ENTER:name="Enter";break;
            case KeyEvent.KEYCODE_ESCAPE:name="Esc";break;
            case KeyEvent.KEYCODE_DPAD_UP:name="ArrowUp";break;
            case KeyEvent.KEYCODE_DPAD_DOWN:name="ArrowDown";break;
            case KeyEvent.KEYCODE_DPAD_RIGHT:name="ArrowRight";break;
            case KeyEvent.KEYCODE_DPAD_LEFT:name="ArrowLeft";break;
            case KeyEvent.KEYCODE_PAGE_UP:name="PageUp";break;
            case KeyEvent.KEYCODE_PAGE_DOWN:name="PageDown";break;
            case KeyEvent.KEYCODE_MOVE_HOME:name="Home";break;
            case KeyEvent.KEYCODE_MOVE_END:name="End";break;
            case KeyEvent.KEYCODE_TAB:name="Tab";break;
            default:
                int cp=e.getUnicodeChar(e.isShiftPressed()?KeyEvent.META_SHIFT_ON:0);
                if(cp==0||!Character.isValidCodePoint(cp))return super.onKeyDown(code,e);
                out.typed(new String(Character.toChars(cp)),e.isCtrlPressed(),e.isAltPressed(),false);return true;
        }
        out.typed(name,e.isCtrlPressed(),e.isAltPressed(),e.isShiftPressed());return true;
    }
}
