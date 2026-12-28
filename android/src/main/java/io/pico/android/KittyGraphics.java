package io.pico.android;

import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Rect;
import android.graphics.RectF;
import android.util.LongSparseArray;
import java.util.ArrayList;
import java.util.Comparator;

/** Visible, decoded Kitty textures for one tab. libghostty computes all placements. */
final class KittyGraphics {
    private static final int STRIDE=19; // android/src/main/cpp/graphics.inc
    private static final int LIMIT=24*1024*1024;
    private static native int[] placements(long vt);
    private static native boolean upload(long vt,int id,Bitmap bitmap);

    // Called synchronously from the libghostty PNG callback on the SSH reader.
    static Bitmap decodePng(byte[] encoded) {
        BitmapFactory.Options o=new BitmapFactory.Options();
        o.inJustDecodeBounds=true;
        BitmapFactory.decodeByteArray(encoded,0,encoded.length,o);
        if(o.outWidth<=0||o.outHeight<=0||o.outWidth>8192||o.outHeight>8192||
                (long)o.outWidth*o.outHeight*4>LIMIT||!"image/png".equals(o.outMimeType))return null;
        o.inJustDecodeBounds=false;
        o.inScaled=false;
        o.inPremultiplied=false;
        o.inPreferredConfig=Bitmap.Config.ARGB_8888;
        return BitmapFactory.decodeByteArray(encoded,0,encoded.length,o);
    }

    private static final class Placement {
        final Bitmap bitmap;
        final int layer,z;
        final Rect source;
        final RectF cells;
        Placement(Bitmap image,int[] data,int i) {
            bitmap=image;layer=data[i+3];z=data[i+4];
            int sx=data[i+11],sy=data[i+12];
            source=new Rect(sx,sy,sx+data[i+13],sy+data[i+14]);
            float cw=data[i+17],ch=data[i+18];
            float x=data[i+5]+data[i+7]/cw,y=data[i+6]+data[i+8]/ch;
            cells=new RectF(x,y,x+data[i+9]/cw,y+data[i+10]/ch);
        }
    }

    private final RectF dest=new RectF();
    private final Paint paint=new Paint(Paint.FILTER_BITMAP_FLAG);
    private final ArrayList<Placement> visible=new ArrayList<>();
    private LongSparseArray<Bitmap> cache=new LongSparseArray<>();
    private int generation=-1;
    int delay;
    void clear(){generation=-1;cache.clear();visible.clear();delay=0;}

    // Runs inside the Vt monitor, so the generation and pixel data are from the same frame.
    void update(long vt,int revision,int next){
        delay=next;
        if(generation==revision)return;
        generation=revision;
        visible.clear();
        int[] data=placements(vt);
        if(data==null){cache.clear();return;}
        LongSparseArray<Bitmap> fresh=new LongSparseArray<>();
        int used=0;
        for(int i=0;i+STRIDE<=data.length;i+=STRIDE){
            long key=(data[i+1]&0xffffffffL)|((long)data[i+2]<<32);
            Bitmap bitmap=fresh.get(key);
            if(bitmap==null){
                int width=data[i+15],height=data[i+16];
                int bytes=width*height*4;
                if(bytes>LIMIT-used)continue;
                bitmap=cache.get(key);
                if(bitmap==null){
                    try{bitmap=Bitmap.createBitmap(width,height,Bitmap.Config.ARGB_8888);}
                    catch(OutOfMemoryError | IllegalArgumentException e){break;}
                    if(!upload(vt,data[i],bitmap)){bitmap.recycle();continue;}
                }
                used+=bytes;
                fresh.put(key,bitmap);
            }
            visible.add(new Placement(bitmap,data,i));
        }
        cache=fresh;
        visible.sort(Comparator.comparingInt((Placement p)->p.layer).thenComparingInt(p->p.z));
    }

    void draw(Canvas canvas,int layer,int left,int top,float cw,float ch){
        for(int i=0;i<visible.size();i++){
            Placement p=visible.get(i);
            if(p.layer!=layer)continue;
            RectF c=p.cells;
            dest.set(left+c.left*cw,top+c.top*ch,left+c.right*cw,top+c.bottom*ch);
            canvas.drawBitmap(p.bitmap,p.source,dest,paint);
        }
    }
}
