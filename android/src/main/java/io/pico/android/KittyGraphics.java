package io.pico.android;

import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Rect;
import android.graphics.RectF;
import android.util.LongSparseArray;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.concurrent.atomic.AtomicInteger;

/** Visible, decoded Kitty textures for one tab. libghostty computes all placements. */
final class KittyGraphics {
    private static final int STRIDE=17; // android/src/main/cpp/graphics.inc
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

    // Each upload has its own texture identity even when it reuses bitmap storage.
    static final class Image {
        final Bitmap bitmap;
        final AtomicInteger readers=new AtomicInteger();
        Image(Bitmap bitmap){this.bitmap=bitmap;}
        boolean fits(int w,int h){return bitmap.getWidth()==w && bitmap.getHeight()==h;}
    }

    static final class Placement {
        final Image image;
        final int layer,z;
        final Rect source;
        final RectF cells;
        Placement(Image image,int[] data,int i) {
            this.image=image;layer=data[i+3];z=data[i+4];
            int sx=data[i+9],sy=data[i+10];
            source=new Rect(sx,sy,sx+data[i+11],sy+data[i+12]);
            float cw=data[i+15],ch=data[i+16];
            float x=data[i+5]/cw,y=data[i+6]/ch;
            cells=new RectF(x,y,x+data[i+7]/cw,y+data[i+8]/ch);
        }
    }

    final ArrayList<Placement> visible=new ArrayList<>();
    private Image spare;
    private LongSparseArray<Image> cache=new LongSparseArray<>();
    private int generation=-1;
    int delay;
    void clear(){generation=-1;spare=null;cache.clear();visible.clear();delay=0;}

    // Runs inside the Vt monitor, so the generation and pixel data are from the same frame.
    void update(long vt,int revision,int next){
        delay=next;
        if(generation==revision)return;
        generation=revision;
        visible.clear();
        int[] data=placements(vt);
        if(data==null){cache.clear();spare=null;return;}
        LongSparseArray<Image> fresh=new LongSparseArray<>();
        int used=0;
        for(int i=0;i+STRIDE<=data.length;i+=STRIDE){
            long key=(data[i+1]&0xffffffffL)|((long)data[i+2]<<32);
            Image image=fresh.get(key);
            if(image==null){
                int width=data[i+13],height=data[i+14];
                int bytes=width*height*4;
                if(bytes>LIMIT-used)continue;
                image=cache.get(key);
                if(image==null){
                    // Only a retired image can be reused. Both the GL thread and
                    // a pending frame may still need to read its original bytes.
                    Bitmap bitmap;
                    if(spare!=null && spare.fits(width,height) && spare.readers.get()==0){
                        bitmap=spare.bitmap;
                        spare=null;
                    }else{
                        try{bitmap=Bitmap.createBitmap(width,height,Bitmap.Config.ARGB_8888);}
                        catch(OutOfMemoryError | IllegalArgumentException e){break;}
                    }
                    if(!upload(vt,data[i],bitmap)){bitmap.recycle();continue;}
                    image=new Image(bitmap);
                }
                used+=bytes;
                fresh.put(key,image);
            }
            visible.add(new Placement(image,data,i));
        }
        // Keep at most one retired frame, and only for a same-sized image stream.
        if(cache.size()==1 && fresh.size()==1 && cache.keyAt(0)!=fresh.keyAt(0)){
            Bitmap nextBitmap=fresh.valueAt(0).bitmap;
            Image old=cache.valueAt(0);
            spare=old.fits(nextBitmap.getWidth(),nextBitmap.getHeight())?old:null;
        }else if(fresh.size()!=1)spare=null;
        cache=fresh;
        visible.sort(Comparator.comparingInt((Placement p)->p.layer).thenComparingInt(p->p.z));
    }
}
