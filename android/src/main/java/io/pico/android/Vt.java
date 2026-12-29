package io.pico.android;

/** A libghostty-vt instance belongs to exactly one terminal tab. All native access is serialized. */
final class Vt implements AutoCloseable {
    static { System.loadLibrary("picovt"); }
    private static native long create(int cols,int rows);
    private static native void free(long ptr);
    private static native byte[] metadata(long ptr,boolean pwd);
    synchronized byte[] takeTitle(){return ptr==0?null:metadata(ptr,false);}
    synchronized byte[] cwd(){return ptr==0?null:metadata(ptr,true);}
    private static native byte[] feed(long ptr,byte[] input,TerminalView clipboard);
    private static native void resize(long ptr,int cols,int rows,int width,int height);
    private static native void scroll(long ptr,int delta);
    private static native int mode(long ptr,int mode);
    private static native int[] cursors(long ptr);
    // Immutable draw list for the latest snapshot. No extra JNI call for a normal terminal.
    private int[] extras;
    int[] extraCursors(){return extras;}
    private static native int snapshot(long ptr,int[] cells);

    private long ptr=create(80,24);
    Vt(){if(ptr==0)throw new IllegalStateException("无法初始化 libghostty");}
    byte[] write(byte[] b){return write(b,null);}
    synchronized byte[] write(byte[] b,TerminalView clipboard){return ptr==0?null:feed(ptr,b,clipboard);}
    synchronized void size(int cols,int rows,int w,int h){if(ptr!=0)resize(ptr,cols,rows,w,h);}
    synchronized void scroll(int delta){if(ptr!=0)scroll(ptr,delta);}
    synchronized boolean mode(int n){return ptr!=0&&mode(ptr,n)!=0;}
    boolean frame(int[] cells){return frame(cells,null);}
    synchronized boolean frame(int[] cells,KittyGraphics images){
        if(ptr==0)return false;
        int delay=snapshot(ptr,cells);
        extras=(cells[2]&4)!=0?cursors(ptr):null;
        cells[2]&=3;
        if(images!=null)images.update(ptr,cells[3],delay);
        return true;
    }
    @Override public synchronized void close(){if(ptr!=0)free(ptr);ptr=0;}
}
