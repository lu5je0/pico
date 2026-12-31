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
import android.icu.lang.UCharacter;
import android.icu.lang.UProperty;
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
    // Four input words per cell, replaced by up to two 28-byte instances per cell plus cursor.
    private static native long prepare(ByteBuffer buffer, int cols, int rows, float left, float top,
        float cw, float ch, int tileWidth, int tileHeight, int pad, int cx, int cy, int cursorCols, int shape,
        int stroke, int beam, int paper, int extraCount);
    private static native int registerFont(int style, byte[] data);
    private static native long renderMask(ByteBuffer buffer,int width,int height,int pad,
        float font,float cellWidth,float lineHeight,int codepoint,int flags,int boxWidth,int boxHeight);
    private static final String[] FACES={"Regular","SemiBold","Italic","SemiBoldItalic"};
    private static final boolean[] loaded=new boolean[FACES.length];
    private static synchronized void ensureFace(Context context,int style) {
        if(loaded[style])return;
        String path="JetBrainsMonoNLNerdFontMono-"+FACES[style]+".ttf";
        // AssetInputStream reports the remaining uncompressed byte count.
        // Keep fonts compressed in the APK and load each weight only once.
        try(var in=new java.io.DataInputStream(context.getAssets().open(path))) {
            byte[] data=new byte[in.available()];
            in.readFully(data);
            if(in.read()!=-1)throw new IllegalStateException("Incomplete font: "+path);
            if(registerFont(style,data)!=0)throw new IllegalStateException("Invalid font: "+path);
            loaded[style]=true;
        } catch(java.io.IOException e) {
            throw new IllegalStateException("Cannot load "+path,e);
        }
    }
    private static final int STRIDE=28; // EmbeddedScene.INSTANCE_WORDS * 4
    private static final int TERMINAL_MASK=1<<15; // free bit in atlas x (max 4095)
    // Cell flags from relay.c. Spacer heads at wrap boundaries are not wide leads.
    private static final int STYLE=15, SPACER=16, WIDE=32;
    private static final String VERTEX = """
        #version 300 es
        layout(location=0) in vec4 bounds;
        layout(location=1) in uvec3 data;
        uniform vec2 viewport;
        uniform float atlasSize;
        uniform bool imageMode;
        uniform vec4 dest;
        uniform vec4 source;
        out highp vec2 uv;
        flat out highp vec4 tint;
        flat out highp vec3 paper;
        flat out highp vec3 linearPaper;
        flat out highp vec4 linearInk;
        vec3 toLinear(vec3 v) {
            return mix(pow((v+0.055)/1.055,vec3(2.4)),v/12.92,lessThanEqual(v,vec3(0.04045)));
        }
        flat out int solid;
        void main(){
            vec2 corner=vec2(gl_VertexID & 1,gl_VertexID >> 1);
            vec4 box=imageMode ? dest : bounds;
            vec2 xy=box.xy+corner*box.zw;
            gl_Position=vec4(xy/viewport*vec2(2.,-2.)+vec2(-1.,1.),0.,1.);
            linearInk=vec4(0.,0.,0.,-1.);
            paper=linearPaper=vec3(0.);
            if(imageMode) {
                uv=source.xy+corner*source.zw;
                tint=vec4(1.); solid=0;
            } else {
                uint c=data.y;
                tint=vec4((c>>16u)&255u,(c>>8u)&255u,c&255u,255u)/255.;
                solid=int(data.x>>31u);
                if(data.z!=0u){
                    uint b=data.z;
                    paper=vec3((b>>16u)&255u,(b>>8u)&255u,b&255u)/255.;
                    linearPaper=toLinear(paper);
                    linearInk.rgb=toLinear(tint.rgb);
                    linearInk.a=0.5*(1.+dot(linearPaper-linearInk.rgb,vec3(0.2126,0.7152,0.0722)));
                }
                uv=(vec2(data.x&65535u,data.x>>16u)+corner*box.zw)/atlasSize;
            }
        }
        """;
    private static final String FRAGMENT = """
        #version 300 es
        precision highp float;
        in highp vec2 uv;
        flat in highp vec4 tint;
        flat in highp vec3 paper;
        flat in highp vec3 linearPaper;
        flat in highp vec4 linearInk;
        flat in int solid;
        uniform sampler2D pixels;
        out vec4 color;
        vec3 toSrgb(vec3 v){
            return mix(1.055*pow(v,vec3(1./2.4))-0.055,12.92*v,lessThanEqual(v,vec3(0.0031308)));
        }
        void main(){
            if(solid==1){color=tint;return;}
            vec4 texel=texture(pixels,uv);
            float m=texel.a;
            if(linearInk.a<0. || m<=0. || m>=1.){color=texel*tint;return;}
            float a=min(1.,1.3*mix(m,pow(m,1./1.7),linearInk.a));
            vec3 value=toSrgb(mix(linearPaper,linearInk.rgb,a));
            // Premultiplied sRGB source for GL_ONE, GL_ONE_MINUS_SRC_ALPHA.
            vec3 rise=(value-paper)/max(1.-paper,vec3(1e-5));
            float opacity=min(1.,max(a,max(rise.r,max(rise.g,rise.b))));
            color=vec4(value-paper*(1.-opacity),opacity);
        }
        """;

    // Two buffers suffice even when SSH output arrives faster than the display.
    private static final class Frame {
        int[] cells=new int[0];
        int cols,rows,stroke,beam;
        int[] extras;
        float left,top,cw,ch,font;
        boolean composing;
        final ArrayList<KittyGraphics.Placement> images=new ArrayList<>();

        void releaseImages(){
            for(KittyGraphics.Placement p:images)p.image.readers.decrementAndGet();
            images.clear();
        }
        void setImages(KittyGraphics source){
            releaseImages();
            for(KittyGraphics.Placement p:source.visible){
                p.image.readers.incrementAndGet();
                images.add(p);
            }
        }
    }
    private final Object lock=new Object();
    private Frame pending=new Frame(),current=new Frame();
    private boolean changed;
    private volatile boolean failed;
    private final Runnable onFailure;
    private final Paint ink=new Paint(Paint.ANTI_ALIAS_FLAG|Paint.SUBPIXEL_TEXT_FLAG);
    private final LongSparseArray<Long> glyphs=new LongSparseArray<>();
    private final IdentityHashMap<KittyGraphics.Image,Integer> textures=new IdentityHashMap<>();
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
    private ByteBuffer buffer,mask;
    private IntBuffer words;

    GpuiGrid(Context context,Typeface mono,Runnable onFailure) {
        super(context);
        this.onFailure=onFailure;
        ink.setTypeface(mono);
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
        current.releaseImages(); pending.releaseImages();
        current=new Frame(); pending=new Frame(); changed=false;
        cached=false;
        textures.clear(); glyphs.clear();
        buffer=null; mask=null; words=null; tile=null; raster=null; pixels=null;
        lastFont=0;
    }

    void submit(int[] cells,int cols,int rows,float left,float top,float cw,float ch,
                float font,int stroke,int beam,String composing,KittyGraphics images,int[] extras) {
        if(failed)return;
        synchronized(lock) {
            Frame f=pending;
            int n=4+cols*rows*5;
            if(f.cells.length<n)f.cells=new int[n];
            System.arraycopy(cells,0,f.cells,0,n);
            f.composing=!composing.isEmpty();
            if(f.composing)overlay(f.cells,cols,rows,composing);
            f.cols=cols; f.rows=rows; f.left=left; f.top=top; f.cw=cw; f.ch=ch;
            f.font=font; f.stroke=stroke; f.beam=beam; f.extras=extras;
            f.setImages(images);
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
        mask=ByteBuffer.allocateDirect(tileW*tileH*4);
        glyphs.clear();
        glTexImage2D(GL_TEXTURE_2D,0,GL_RGBA,extent,extent,0,GL_RGBA,GL_UNSIGNED_BYTE,null);
        glUniform1f(atlasSize,extent);
    }
    // Rasterize a tile only on an atlas miss. Cursor and tint stay on the GPU.
    private long glyph(int cp,int combining,int style,Frame f,int cell) {
        long key=cp|((long)combining<<21)|((long)style<<42);
        // Fractional grids alternate between two integer widths/heights.
        // Only box glyphs need atlas variants for the snapped cell edges.
        int w=0,h=0;
        if(cp>=0x2500&&cp<=0x257f&&combining==0){
            int col=cell%f.cols,row=cell/f.cols-firstRow;
            float top=f.top+firstRow*f.ch;
            w=Math.round(f.left+(col+1)*f.cw)-Math.round(f.left+col*f.cw);
            h=Math.round(top+(row+1)*f.ch)-Math.round(top+row*f.ch);
            key|=(long)(w&1)<<48|(long)(h&1)<<49;
        }
        Long old=glyphs.get(key);
        if(old!=null)return old;
        int index=glyphs.size(),pitch=extent/tileW;
        if(index>=pitch*(extent/tileH))return -1;
        int x=index%pitch*tileW,y=index/pitch*tileH;
        long crop=-1;
        if(combining==0) {
            ensureFace(getContext(),style&3);
            crop=renderMask(mask,tileW,tileH,pad,lastFont,lastW,lastH,cp,style,w,h);
        }
        boolean terminal=crop>=0;
        if(crop==-1) {
            // Android shapes entire combining clusters and system-only fonts.
            crop=systemTile(cp,combining,style,x,y)&0xffffffffL;
        } else {
            if(crop<0)throw new IllegalStateException("FreeType glyph rasterization failed");
            glTexSubImage2D(GL_TEXTURE_2D,0,x,y,tileW,tileH,GL_RGBA,GL_UNSIGNED_BYTE,mask);
        }
        long id=crop<<32|x|(y<<16)|(terminal?TERMINAL_MASK:0);
        glyphs.put(key,id);
        return id;
    }
    private int systemTile(int cp,int combining,int style,int x,int y) {
        ink.setColor(0xffffffff);
        ink.setFakeBoldText((style&1)!=0);
        ink.setTextSkewX((style&2)==0?0:-.19f);
        ink.setUnderlineText((style&4)!=0);
        ink.setStrikeThruText((style&8)!=0);
        int n=Character.toChars(cp,text,0);
        if(combining>0)n+=Character.toChars(combining,text,n);
        tile.eraseColor(0);
        // Use the advance of the whole cluster, preserving punctuation bearings.
        // Only measure on atlas misses. Cursor and selection stay on the VT grid.
        int inset=(style&WIDE)==0?0:Math.max(0,Math.round(lastW-ink.measureText(text,0,n)*.5f));
        raster.drawText(text,0,n,pad+inset,baseline,ink);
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
        return crop;
    }
    private boolean populate(Frame f,int cursor) {
        words.clear();
        for(int i=firstRow*f.cols;i<endRow*f.cols;i++){
            int k=4+5*i,cp=f.cells[k],flags=f.cells[k+3],extra=f.cells[k+4];
            long id=-1;
            if(cp!=0x10eeee&&(flags&SPACER)==0&&((cp!=0&&cp!=32)||(flags&12)!=0)){
                id=glyph(cp>0&&Character.isValidCodePoint(cp)?cp:32,
                    extra>0&&Character.isValidCodePoint(extra)?extra:0,flags&(STYLE|WIDE),f,i);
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
        glVertexAttribIPointer(1,3,GL_UNSIGNED_INT,STRIDE,first*STRIDE+16);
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
            Bitmap b=p.image.bitmap;
            Integer id=textures.get(p.image);
            if(id==null){
                id=texture(GL_LINEAR);
                GLUtils.texImage2D(GL_TEXTURE_2D,0,b,0);
                textures.put(p.image,id);
            }else glBindTexture(GL_TEXTURE_2D,id);
            RectF c=p.cells;
            Rect r=p.source;
            float w=b.getWidth(),h=b.getHeight();
            glUniform4f(dest,f.left+c.left*f.cw,f.top+c.top*f.ch,c.width()*f.cw,c.height()*f.ch);
            glUniform4f(source,r.left/w,r.top/h,r.width()/w,r.height()/h);
            glDrawArrays(GL_TRIANGLE_STRIP,0,4);
        }
    }
    private static int span(int cp) {
        if(cp<128)return 1;
        int type=Character.getType(cp);
        if(type==Character.NON_SPACING_MARK||type==Character.ENCLOSING_MARK||type==Character.FORMAT)return 0;
        int width=UCharacter.getIntPropertyValue(cp,UProperty.EAST_ASIAN_WIDTH);
        return width==UCharacter.EastAsianWidth.WIDE||width==UCharacter.EastAsianWidth.FULLWIDTH||
                UCharacter.hasBinaryProperty(cp,UProperty.EMOJI_PRESENTATION)?2:1;
    }

    // Modify only the submitted snapshot. Composition uses the normal glyph atlas,
    // cell origins and baseline, and cannot alter the VT or its scrollback.
    static void overlay(int[] cells,int cols,int rows,String value) {
        int col=cells[0],row=cells[1];
        if(col<0||col>=cols||row<0||row>=rows)return;
        int start=value.length(),width=0;
        while(start>0){
            int cp=value.codePointBefore(start),w=span(cp);
            if(width+w>cols)break;
            start-=Character.charCount(cp);
            width+=w;
        }
        if(width==0)return;
        col=Math.min(col,cols-width);
        int k=4+5*(row*cols+col),previous=-1;
        // Do not leave half of an underlying wide glyph visible at the edge.
        if(col>0&&(cells[k+3]&SPACER)!=0&&(cells[k-2]&WIDE)!=0){
            cells[k-5]=cells[k-2]=cells[k-1]=0;
        }
        for(int i=start;i<value.length();){
            int cp=value.codePointAt(i),w=span(cp);
            i+=Character.charCount(cp);
            if(w==0){
                if(previous>=0)cells[previous+4]=cp;
                continue;
            }
            previous=k;
            for(int part=0;part<w;part++,k+=5){
                cells[k]=part==0?cp:0;
                cells[k+1]=Ui.BLACK;
                cells[k+2]=0xffebdcb2;
                cells[k+3]=part==1?SPACER:w==2?WIDE:0;
                cells[k+4]=0;
            }
        }
    }

    private void render(Frame f) {
        // A new browser frame usually replaces exactly one same-size texture.
        // Keep its allocation; an unchanged generation never needs an upload.
        if(textures.size()==1 && f.images.size()==1){
            KittyGraphics.Image image=f.images.get(0).image;
            if(!textures.containsKey(image)){
                KittyGraphics.Image old=textures.keySet().iterator().next();
                Bitmap b=image.bitmap;
                if(old.fits(b.getWidth(),b.getHeight())){
                    int id=textures.remove(old);
                    glBindTexture(GL_TEXTURE_2D,id);
                    GLUtils.texSubImage2D(GL_TEXTURE_2D,0,0,0,b);
                    textures.put(image,id);
                }
            }
        }
        if(!textures.isEmpty())textures.entrySet().removeIf(entry->{
            for(KittyGraphics.Placement p:f.images)if(p.image==entry.getKey())return false;
            names[0]=entry.getValue();glDeleteTextures(1,names,0);return true;
        });
        int extraCount=f.extras==null?0:f.extras.length/4;
        int bytes=(f.cols*f.rows*2+1+extraCount)*STRIDE;
        if(buffer==null||buffer.capacity()<bytes){
            buffer=ByteBuffer.allocateDirect(bytes).order(ByteOrder.nativeOrder());
            words=buffer.asIntBuffer();
        }
        glBindTexture(GL_TEXTURE_2D,atlas);
        if(f.font!=lastFont||f.cw!=lastW||f.ch!=lastH)resetAtlas(f,1024);
        // Use the same lead cell for the dark glyph and its block. A spacer
        // at a soft wrap has no wide lead to its left and stays one cell.
        int cx=f.cells[0],cy=f.cells[1],shape=f.cells[2],cursorCols=1;
        if(f.composing||cx<0||cx>=f.cols||cy<firstRow||cy>=endRow)cx=-1;
        if(cx>=0&&shape!=1){
            int flags=4+5*(cy*f.cols+cx)+3;
            if(cx>0&&(f.cells[flags]&SPACER)!=0&&(f.cells[flags-5]&WIDE)!=0){
                cx--;
                flags-=5;
            }
            if(cx+1<f.cols&&(f.cells[flags]&WIDE)!=0)cursorCols=2;
        }
        int cursor=cx>=0&&shape==0?cy*f.cols+cx:-1;
        if(!populate(f,cursor)){
            glyphs.clear();
            // A dense CJK page may have more distinct glyphs than a 1K atlas.
            while(!populate(f,cursor)){
                glGetIntegerv(GL_MAX_TEXTURE_SIZE,names,0);
                if(extent>=Math.min(4096,names[0]))throw new IllegalStateException("Glyph atlas exhausted");
                resetAtlas(f,extent*2);
            }
        }
        // Cursor frames repaint the full grid, so the draw list's cell offsets
        // are relative to the first word of this buffer.
        if(extraCount>0)words.put(f.extras);
        long counts=prepare(buffer,f.cols,endRow-firstRow,f.left,f.top+firstRow*f.ch,f.cw,f.ch,tileW,tileH,pad,
            cx,cy-firstRow,cursorCols,shape,f.stroke,f.beam,Ui.BLACK,extraCount);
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
                f.top!=prev.top||f.left!=prev.left||f.font!=prev.font||f.stroke!=prev.stroke||f.beam!=prev.beam||
                f.extras!=null||prev.extras!=null||
                !f.images.isEmpty())return;
        int start=4,stop=4+5*f.cols*f.rows;
        while(start<stop&&f.cells[start]==prev.cells[start])start++;
        int end=stop;
        while(end>start&&f.cells[end-1]==prev.cells[end-1])end--;
        int stride=5*f.cols;
        firstRow=(start-4)/stride;
        endRow=start==stop?0:(end-4+stride-1)/stride;
        if(f.composing!=prev.composing||f.cells[0]!=prev.cells[0]||f.cells[1]!=prev.cells[1]||f.cells[2]!=prev.cells[2]){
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
                pending.releaseImages();
                changed=false;
            }else{
                firstRow=0;endRow=cached?0:current.rows;
            }
        }
        if(current.cols==0||width<=0||height<=0){glClear(GL_COLOR_BUFFER_BIT);return;}
        try {
            boolean retain=current.images.isEmpty()&&cacheAvailable();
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
