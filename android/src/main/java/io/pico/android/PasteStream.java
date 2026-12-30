package io.pico.android;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;

/** Blocking adapter used only by the transfer worker. Rust owns framing and commit. */
abstract class PasteStream {
    static { System.loadLibrary("picocore"); }

    private volatile InputStream source;
    private int current=-1;
    private InputStream in;
    private OutputStream out;
    private String paths,error;
    private Exception failure;
    volatile boolean cancelled;
    volatile long activity=System.nanoTime();

    abstract InputStream open(int index) throws IOException;
    abstract void progress(int index,long done,long total,long speed);

    void closeSource() {
        InputStream s=source;
        if(s!=null)try{s.close();}catch(IOException ignored){}
    }

    final String copy(String items,boolean local,InputStream in,OutputStream out) throws IOException {
        this.in=in;
        this.out=out;
        try {
            transfer(items.getBytes(StandardCharsets.UTF_8),local);
        } finally {
            closeSource();
        }
        if(cancelled)throw new IOException("已取消粘贴");
        if(failure!=null)throw new IOException("剪贴板文件或传输通道不可用",failure);
        if(paths==null)throw new IOException(error==null?"文件粘贴失败":error);
        return paths;
    }

    private native void transfer(byte[] json,boolean local);
    private int onBlock(int op,int index,byte[] buffer,int length,long done,long total,long speed) {
        activity=System.nanoTime();
        try {
            switch(op){
                case 1:
                    if(cancelled)return -1;
                    if(current!=index){
                        closeSource();
                        source=open(index);
                        if(source==null)throw new IOException("无法读取文件");
                        current=index;
                    }
                    return Math.max(0,source.read(buffer,0,length));
                case 2:return Math.max(0,in.read(buffer,0,length));
                case 3:out.write(buffer,0,length);return length;
                case 4:return cancelled?1:0;
                case 5:progress(index,done,total,speed);return 0;
                case 6:out.flush();return 0;
                case 7:paths=new String(buffer,0,length,StandardCharsets.UTF_8);return 0;
                case 8:error=new String(buffer,0,length,StandardCharsets.UTF_8);return 0;
                default:return -1;
            }
        } catch(IOException|RuntimeException e) {
            failure=e;
            return -1;
        }
    }
}
