package io.pico.android;

import java.util.Arrays;
import java.util.function.Consumer;

/** One SSH reader. The shared Rust scanner borrows each chunk only for a
 * single step. The original byte array goes straight through on normal data. */
final class RelayViewport {
    static { System.loadLibrary("picocore"); }

    static final int MAX_COLS=512,MAX_ROWS=256;
    private static final int PENDING=-1,RESIZE=-2;
    private final byte[] prefix=new byte[32]; // longest incomplete record is 27 bytes
    private final int[] info=new int[4]; // bytes consumed, columns, rows, owner
    private int used;
    static native int groupSize(int flags,int width,int height);
    private java.util.function.IntConsumer capabilities;
    RelayViewport capabilities(java.util.function.IntConsumer consumer){capabilities=consumer;return this;}

    interface Resize { void apply(int columns,int rows,boolean owner); }
    private final Consumer<byte[]> output;
    private final Resize resize;

    RelayViewport(Consumer<byte[]> output,Resize resize){this.output=output;this.resize=resize;}

    static native float fit(int width,int height,int virtualWidth,int virtualHeight);
    private static native int next(byte[] input,int pos,byte[] prefix,int used,int maxRows,int[] info);

    void feed(byte[] data){
        int pos=0;
        while(pos<data.length){
            int n=next(data,pos,prefix,used,MAX_ROWS,info);
            if(n==PENDING){
                System.arraycopy(data,pos,prefix,used,data.length-pos);
                used+=data.length-pos;
                return;
            }
            if(n==RESIZE){
                pos+=info[0];
                used=0;
                if(capabilities!=null)capabilities.accept(info[3]);
                resize.apply(info[1],info[2],(info[3]&1)!=0);
                continue;
            }
            if(n<0||n==0&&used==0)throw new IllegalStateException("无法解析终端尺寸");
            byte[] bytes;
            if(used==0){
                bytes=n==data.length?data:Arrays.copyOfRange(data,pos,pos+n);
            }else{
                bytes=new byte[used+n];
                System.arraycopy(prefix,0,bytes,0,used);
                System.arraycopy(data,pos,bytes,used,n);
                used=0;
            }
            pos+=n;
            output.accept(bytes);
        }
    }
    void flush(){
        if(used==0)return;
        byte[] bytes=Arrays.copyOf(prefix,used);
        used=0;
        output.accept(bytes);
    }
}
