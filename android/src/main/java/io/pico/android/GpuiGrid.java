package io.pico.android;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.opengl.GLSurfaceView;
import android.opengl.GLUtils;
import android.util.Log;
import android.util.LongSparseArray;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.IntBuffer;
import java.util.ArrayList;
import java.util.IdentityHashMap;
import javax.microedition.khronos.egl.EGLConfig;
import javax.microedition.khronos.opengles.GL10;
import static android.opengl.GLES30.*;

/** Android hosts an embedded GPUI scene. Only the GL thread touches the atlas and GPU. */
final class GpuiGrid extends GLSurfaceView implements GLSurfaceView.Renderer {
    static { System.loadLibrary("pico_gpui"); }
    // Four input words per cell, replaced by up to two 24-byte instances per cell plus cursor.
    private static native long prepare(ByteBuffer buffer, int cols, int rows, float left, float top,
        float cw, float ch, int tileWidth, int tileHeight, int pad, int cx, int cy, int shape,
        int stroke, int paper);
    private static final int STRIDE=24;
    private static final String VERTEX = """
        #version 300 es
        layout(location=0) in vec4 bounds;
        layout(location=1) in uvec2 data;
        uniform vec2 viewport;
        uniform float atlasSize;
        uniform bool imageMode;
        uniform vec4 dest;
        uniform vec4 source;
        out highp vec2 uv;
        flat out lowp vec4 tint;
        flat out int solid;
        void main(){
            vec2 corner=vec2(gl_VertexID & 1,gl_VertexID >> 1);
            vec4 box=imageMode ? dest : bounds;
            vec2 xy=box.xy+corner*box.zw;
            gl_Position=vec4(xy/viewport*vec2(2.,-2.)+vec2(-1.,1.),0.,1.);
            if(imageMode) {
                uv=source.xy+corner*source.zw;
                tint=vec4(1.); solid=0;
            } else {
                uint c=data.y;
                tint=vec4((c>>16u)&255u,(c>>8u)&255u,c&255u,255u)/255.;
                solid=data.x==0xffffffffu ? 1 : 0;
                uv=(vec2(data.x&65535u,data.x>>16u)+corner*box.zw)/atlasSize;
            }
        }
        """;
    private static final String FRAGMENT = """
        #version 300 es
        precision highp float;
        in highp vec2 uv;
        flat in lowp vec4 tint;
        flat in int solid;
        uniform sampler2D pixels;
        out vec4 color;
        void main(){ color=solid==1 ? tint : texture(pixels,uv)*tint; }
        """;

    // Two buffers suffice even when SSH output arrives faster than the display.
    private static final class Frame {
        int[] cells=new int[0];
        int cols,rows,stroke;
        float left,top,cw,ch,font,preeditSize;
        String composing="";
        final ArrayList<KittyGraphics.Placement> images=new ArrayList<>();
    }
    private final Object lock=new Object();
    private Frame pending=new Frame(),current=new Frame();
    private boolean changed;
    private volatile boolean failed;
    private final Runnable onFailure;
    private final Paint ink=new Paint(Paint.ANTI_ALIAS_FLAG|Paint.SUBPIXEL_TEXT_FLAG);
    private final LongSparseArray<Long> glyphs=new LongSparseArray<>();
    private final IdentityHashMap<Bitmap,Integer> textures=new IdentityHashMap<>();
    private final int[] names=new int[1];
    private final char[] text=new char[4];
    private int width,height,program,instances,atlas,extent,tileW,tileH,pad,baseline;
    private int cacheTexture,cacheFbo;
    private boolean cached;
    private int firstRow,endRow;
    private int imageMode,source,dest,atlasSize;
    private float lastFont,lastW,lastH;
    private Bitmap tile;
    private int[] pixels;
    private Canvas raster;
    private final Paint preedit=new Paint(Paint.ANTI_ALIAS_FLAG|Paint.SUBPIXEL_TEXT_FLAG);
    private int preeditTexture;
    private Bitmap label;
    private String labelText="";
    private ByteBuffer buffer;
    private IntBuffer words;

    GpuiGrid(Context context,Typeface mono,Runnable onFailure) {
        super(context);
        this.onFailure=onFailure;
        ink.setTypeface(mono);
        preedit.setTypeface(mono);preedit.setColor(Ui.BLACK);
        ink.setFontFeatureSettings("'liga' 0, 'calt' 0");
        setFocusable(false);
        setEGLContextClientVersion(3);
        setRenderer(this);
        setRenderMode(RENDERMODE_WHEN_DIRTY);
    }

    @Override protected void onDetachedFromWindow() {
        // GLSurfaceView joins the GL thread here. A hidden tab keeps its VT,
        // but no longer needs a second copy of its grid or image references.
        super.onDetachedFromWindow();
        current=new Frame(); pending=new Frame(); changed=false;
        cached=false;
        textures.clear(); glyphs.clear();
        buffer=null; words=null; tile=null; raster=null; pixels=null;
        label=null; labelText=""; lastFont=0;
    }

    void submit(int[] cells,int cols,int rows,float left,float top,float cw,float ch,
                float font,int stroke,String composing,float preeditSize,KittyGraphics images) {
        if(failed)return;
        synchronized(lock) {
            Frame f=pending;
            int n=4+cols*rows*5;
            if(f.cells.length<n)f.cells=new int[n];
            System.arraycopy(cells,0,f.cells,0,n);
            f.composing=composing; f.preeditSize=preeditSize;
            f.cols=cols; f.rows=rows; f.left=left; f.top=top; f.cw=cw; f.ch=ch;
            f.font=font; f.stroke=stroke;
            f.images.clear(); f.images.addAll(images.visible);
            changed=true;
        }
        requestRender();
    }

    private void fail(Throwable t) {
        if(!failed) {
            failed=true;
            Log.e("pico-gpui","GPUI terminal rendering failed",t);
            post(onFailure);
        }
    }
    private static int shader(int type,String code) {
        int s=glCreateShader(type);
        glShaderSource(s,code);
        glCompileShader(s);
        int[] status=new int[1];
        glGetShaderiv(s,GL_COMPILE_STATUS,status,0);
        if(status[0]==0)throw new IllegalStateException(glGetShaderInfoLog(s));
        return s;
    }
    private int texture(int filter) {
        glGenTextures(1,names,0);
        glBindTexture(GL_TEXTURE_2D,names[0]);
        glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MIN_FILTER,filter);
        glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_MAG_FILTER,filter);
        glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_WRAP_S,GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D,GL_TEXTURE_WRAP_T,GL_CLAMP_TO_EDGE);
        return names[0];
    }
    @Override public void onSurfaceCreated(GL10 ignored,EGLConfig config) {
        try {
            textures.clear(); glyphs.clear(); lastFont=0;
            cacheTexture=cacheFbo=0;
            cached=false;
            int vs=shader(GL_VERTEX_SHADER,VERTEX),fs=shader(GL_FRAGMENT_SHADER,FRAGMENT);
            program=glCreateProgram();
            glAttachShader(program,vs); glAttachShader(program,fs);
            glLinkProgram(program);
            glDeleteShader(vs); glDeleteShader(fs);
            glGetProgramiv(program,GL_LINK_STATUS,names,0);
            if(names[0]==0)throw new IllegalStateException(glGetProgramInfoLog(program));
            glUseProgram(program);
            imageMode=glGetUniformLocation(program,"imageMode");
            source=glGetUniformLocation(program,"source");
            dest=glGetUniformLocation(program,"dest");
            atlasSize=glGetUniformLocation(program,"atlasSize");
            glGenBuffers(1,names,0);
            instances=names[0];
            preeditTexture=texture(GL_LINEAR);
            labelText="";
            atlas=texture(GL_NEAREST);
            glEnable(GL_BLEND);
            glBlendFunc(GL_ONE,GL_ONE_MINUS_SRC_ALPHA);
            int bg=Ui.BLACK;
            glClearColor(((bg>>16)&255)/255f,((bg>>8)&255)/255f,(bg&255)/255f,1f);
        } catch(RuntimeException | LinkageError e) { fail(e); }
    }
    @Override public void onSurfaceChanged(GL10 ignored,int w,int h) {
        width=w; height=h;
        cached=false;
        if(cacheFbo!=0){
            names[0]=cacheFbo;glDeleteFramebuffers(1,names,0);
            names[0]=cacheTexture;glDeleteTextures(1,names,0);
            cacheFbo=cacheTexture=0;
        }
        glViewport(0,0,w,h);
        if(!failed)glUniform2f(glGetUniformLocation(program,"viewport"),w,h);
    }
    private void resetAtlas(Frame f,int extent) {
        lastFont=f.font; lastW=f.cw; lastH=f.ch;
        ink.setTextSize(f.font);
        Paint.FontMetricsInt metrics=ink.getFontMetricsInt();
        pad=Math.max(1,(int)Math.ceil(f.font*.14f));
        tileW=(int)Math.ceil(2*f.cw)+pad*2;
        tileH=(int)Math.ceil(f.ch)+pad*2;
        baseline=pad+Math.round((f.ch-metrics.ascent-metrics.descent)*.5f);
        this.extent=extent;
        tile=Bitmap.createBitmap(tileW,tileH,Bitmap.Config.ARGB_8888);
        raster=new Canvas(tile);
        pixels=new int[tileW*tileH];
        glyphs.clear();
        glTexImage2D(GL_TEXTURE_2D,0,GL_RGBA,extent,extent,0,GL_RGBA,GL_UNSIGNED_BYTE,null);
        glUniform1f(atlasSize,extent);
    }
    // Only a missing glyph crosses the Android font rasterizer. Colors and the
    // cursor are instance data, so moving the cursor never invalidates the atlas.
    private long glyph(int cp,int combining,int style) {
        long key=cp|((long)combining<<21)|((long)style<<42);
        Long old=glyphs.get(key);
        if(old!=null)return old;
        int index=glyphs.size(),pitch=extent/tileW;
        if(index>=pitch*(extent/tileH))return -1;
        ink.setColor(0xffffffff);
        ink.setFakeBoldText((style&1)!=0);
        ink.setTextSkewX((style&2)==0?0:-.19f);
        ink.setUnderlineText((style&4)!=0);
        ink.setStrikeThruText((style&8)!=0);
        int n=Character.toChars(cp,text,0);
        if(combining>0)n+=Character.toChars(combining,text,n);
        tile.eraseColor(0);
        raster.drawText(text,0,n,pad,baseline,ink);
        int x=index%pitch*tileW,y=index/pitch*tileH;
        GLUtils.texSubImage2D(GL_TEXTURE_2D,0,x,y,tile);
        // Measure actual ink once. Normal Latin letters need only a fraction
        // of a wide cell. Include decorations, accents and italic overhangs.
        int crop=0;
        if(tileW<=255&&tileH<=255){
            tile.getPixels(pixels,0,tileW,0,0,tileW,tileH);
            int l=tileW,r=0,t=tileH,b=0;
            for(int j=0;j<tileH;j++)for(int i=0;i<tileW;i++){
                if((pixels[j*tileW+i]>>>24)==0)continue;
                l=Math.min(l,i);t=Math.min(t,j);r=Math.max(r,i+1);b=Math.max(b,j+1);
            }
            if(r>l)crop=l|(t<<8)|((r-l)<<16)|((b-t)<<24);
        }
        long id=(long)crop<<32|x|(y<<16);
        glyphs.put(key,id);
        return id;
    }
    private boolean populate(Frame f) {
        words.clear();
        int cursor=f.composing.isEmpty()&&f.cells[0]>=0&&f.cells[1]>=0&&f.cells[2]==0?f.cells[1]*f.cols+f.cells[0]:-1;
        for(int i=firstRow*f.cols;i<endRow*f.cols;i++){
            int k=4+5*i,cp=f.cells[k],flags=f.cells[k+3],extra=f.cells[k+4];
            long id=-1;
            if(cp!=0x10eeee&&(flags&16)==0&&((cp!=0&&cp!=32)||(flags&12)!=0)){
                id=glyph(cp>0&&Character.isValidCodePoint(cp)?cp:32,
                    extra>0&&Character.isValidCodePoint(extra)?extra:0,flags&15);
                if(id==-1)return false;
            }
            words.put(f.cells[k+2]).put(i==cursor?0xff191919:f.cells[k+1]).put((int)id).put((int)(id>>>32));
        }
        return true;
    }
    private void draw(int first,int end) {
        if(first>=end)return;
        glUniform1i(imageMode,0);
        glBindTexture(GL_TEXTURE_2D,atlas);
        glVertexAttribPointer(0,4,GL_FLOAT,false,STRIDE,first*STRIDE);
        glVertexAttribIPointer(1,2,GL_UNSIGNED_INT,STRIDE,first*STRIDE+16);
        glEnableVertexAttribArray(0); glEnableVertexAttribArray(1);
        glVertexAttribDivisor(0,1); glVertexAttribDivisor(1,1);
        glDrawArraysInstanced(GL_TRIANGLE_STRIP,0,4,end-first);
    }
    private void images(Frame f,int layer){
        if(f.images.isEmpty())return;
        glDisableVertexAttribArray(0);glDisableVertexAttribArray(1);
        glUniform1i(imageMode,1);
        for(KittyGraphics.Placement p:f.images){
            if(p.layer!=layer)continue;
            Bitmap b=p.bitmap;
            Integer id=textures.get(b);
            if(id==null){
                id=texture(GL_LINEAR);
                GLUtils.texImage2D(GL_TEXTURE_2D,0,b,0);
                textures.put(b,id);
            }else glBindTexture(GL_TEXTURE_2D,id);
            RectF c=p.cells;
            Rect r=p.source;
            float w=b.getWidth(),h=b.getHeight();
            glUniform4f(dest,f.left+c.left*f.cw,f.top+c.top*f.ch,c.width()*f.cw,c.height()*f.ch);
            glUniform4f(source,r.left/w,r.top/h,r.width()/w,r.height()/h);
            glDrawArrays(GL_TRIANGLE_STRIP,0,4);
        }
    }
    private void drawPreedit(Frame f) {
        int col=f.cells[0],row=f.cells[1];
        if(f.composing.isEmpty()||col<0||row<0||row>=f.rows)return;
        glBindTexture(GL_TEXTURE_2D,preeditTexture);
        if(!labelText.equals(f.composing)||preedit.getTextSize()!=f.preeditSize||label.getHeight()!=Math.max(1,Math.round(f.ch*.8f))){
            preedit.setTextSize(f.preeditSize);
            labelText=f.composing;
            int inset=Math.max(1,f.stroke/2);
            int w=Math.min(4096,(int)Math.ceil(preedit.measureText(labelText))+inset*2);
            int h=Math.max(1,Math.round(f.ch*.8f));
            if(label==null||label.getWidth()!=w||label.getHeight()!=h)
                label=Bitmap.createBitmap(w,h,Bitmap.Config.ARGB_8888);
            label.eraseColor(0xffebdcb2);
            new Canvas(label).drawText(labelText,inset,(h-preedit.ascent()-preedit.descent())*.5f,preedit);
            GLUtils.texImage2D(GL_TEXTURE_2D,0,label,0);
        }
        glDisableVertexAttribArray(0);glDisableVertexAttribArray(1);
        glUniform1i(imageMode,1);
        float x=Math.max(0,Math.min(col*f.cw,f.cols*f.cw-label.getWidth()));
        glUniform4f(dest,Math.round(f.left+x),Math.round(f.top+(row+.1f)*f.ch),label.getWidth(),label.getHeight());
        glUniform4f(source,0,0,1,1);
        glDrawArrays(GL_TRIANGLE_STRIP,0,4);
    }

    private void render(Frame f) {
        if(!textures.isEmpty())textures.entrySet().removeIf(entry->{
            for(KittyGraphics.Placement p:f.images)if(p.bitmap==entry.getKey())return false;
            names[0]=entry.getValue();glDeleteTextures(1,names,0);return true;
        });
        int bytes=(f.cols*f.rows*2+1)*STRIDE;
        if(buffer==null||buffer.capacity()<bytes){
            buffer=ByteBuffer.allocateDirect(bytes).order(ByteOrder.nativeOrder());
            words=buffer.asIntBuffer();
        }
        glBindTexture(GL_TEXTURE_2D,atlas);
        if(f.font!=lastFont||f.cw!=lastW||f.ch!=lastH)resetAtlas(f,1024);
        if(!populate(f)){
            glyphs.clear();
            // A dense CJK page may have more distinct glyphs than a 1K atlas.
            while(!populate(f)){
                glGetIntegerv(GL_MAX_TEXTURE_SIZE,names,0);
                if(extent>=Math.min(4096,names[0]))throw new IllegalStateException("Glyph atlas exhausted");
                resetAtlas(f,extent*2);
            }
        }
        long counts=prepare(buffer,f.cols,endRow-firstRow,f.left,f.top+firstRow*f.ch,f.cw,f.ch,tileW,tileH,pad,
            f.composing.isEmpty()?f.cells[0]:-1,f.cells[1]-firstRow,f.cells[2],f.stroke,Ui.BLACK);
        if(counts<0)throw new IllegalStateException("Invalid terminal grid");
        int n=(int)counts,backgrounds=(int)(counts>>>32);
        glBindBuffer(GL_ARRAY_BUFFER,instances);
        glBufferData(GL_ARRAY_BUFFER,n*STRIDE,buffer,GL_STREAM_DRAW);
        int x=Math.round(f.left),y=Math.round(f.top+firstRow*f.ch),bottom=Math.round(f.top+f.ch*endRow);
        glEnable(GL_SCISSOR_TEST);
        glScissor(x,height-bottom,Math.round(f.left+f.cw*f.cols)-x,bottom-y);
        if(firstRow!=0||endRow!=f.rows)glClear(GL_COLOR_BUFFER_BIT);
        images(f,0);
        draw(0,backgrounds);
        images(f,1);
        draw(backgrounds,n);
        images(f,2);
        drawPreedit(f);
        glDisable(GL_SCISSOR_TEST);
        int error=glGetError();
        if(error!=GL_NO_ERROR)throw new IllegalStateException("OpenGL ES error "+error);
    }
    // Swapchain buffers have no guaranteed contents after present. Retain
    // one opaque frame for editing, bounded to 16 MiB. Never reuse it across
    // an image, an IME overlay, a resize or an EGL context change.
    private boolean cacheAvailable(){
        if(cacheFbo!=0)return true;
        if((long)width*height>4194304)return false;
        cacheTexture=texture(GL_NEAREST);
        glTexStorage2D(GL_TEXTURE_2D,1,GL_RGBA8,width,height);
        glGenFramebuffers(1,names,0);cacheFbo=names[0];
        glBindFramebuffer(GL_FRAMEBUFFER,cacheFbo);
        glFramebufferTexture2D(GL_FRAMEBUFFER,GL_COLOR_ATTACHMENT0,GL_TEXTURE_2D,cacheTexture,0);
        if(glCheckFramebufferStatus(GL_FRAMEBUFFER)!=GL_FRAMEBUFFER_COMPLETE)
            throw new IllegalStateException("Cannot allocate grid cache");
        glBindFramebuffer(GL_FRAMEBUFFER,0);
        return true;
    }

    private void damage(Frame f,Frame prev){
        firstRow=0;endRow=f.rows;
        if(!cached||f.cols!=prev.cols||f.rows!=prev.rows||f.cw!=prev.cw||f.ch!=prev.ch||
                f.top!=prev.top||f.left!=prev.left||f.font!=prev.font||f.stroke!=prev.stroke||
                !f.images.isEmpty()||!f.composing.isEmpty())return;
        int start=4,stop=4+5*f.cols*f.rows;
        while(start<stop&&f.cells[start]==prev.cells[start])start++;
        int end=stop;
        while(end>start&&f.cells[end-1]==prev.cells[end-1])end--;
        int stride=5*f.cols;
        firstRow=(start-4)/stride;
        endRow=start==stop?0:(end-4+stride-1)/stride;
        if(f.cells[0]!=prev.cells[0]||f.cells[1]!=prev.cells[1]||f.cells[2]!=prev.cells[2]){
            for(int y:new int[]{f.cells[1],prev.cells[1]})if(y>=0&&y<f.rows){
                firstRow=Math.min(firstRow,y);endRow=Math.max(endRow,y+1);
            }
        }
    }
    @Override public void onDrawFrame(GL10 ignored) {
        if(failed)return;
        synchronized(lock){
            if(changed){
                damage(pending,current);
                Frame tmp=current;current=pending;pending=tmp;
                pending.images.clear();
                changed=false;
            }else{
                firstRow=0;endRow=cached?0:current.rows;
            }
        }
        if(current.cols==0||width<=0||height<=0){glClear(GL_COLOR_BUFFER_BIT);return;}
        try {
            boolean retain=current.images.isEmpty()&&current.composing.isEmpty()&&cacheAvailable();
            if(retain)glBindFramebuffer(GL_FRAMEBUFFER,cacheFbo);
            if(firstRow<endRow){
                if(firstRow==0&&endRow==current.rows)glClear(GL_COLOR_BUFFER_BIT);
                render(current);
            }
            if(retain){
                glBindFramebuffer(GL_DRAW_FRAMEBUFFER,0);
                glBlitFramebuffer(0,0,width,height,0,0,width,height,GL_COLOR_BUFFER_BIT,GL_NEAREST);
                glBindFramebuffer(GL_READ_FRAMEBUFFER,0);
            }
            cached=retain;
        }catch(RuntimeException | LinkageError | OutOfMemoryError failure){fail(failure);}
    }
}
