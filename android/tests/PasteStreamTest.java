package io.pico.android;

import java.io.*;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.Arrays;
import java.util.concurrent.TimeUnit;

/** Host-side integration: JNI against stock OpenSSH and the real Termux helper. */
public final class PasteStreamTest extends PasteStream {
    private static final int SIZE=32*1024*48+7;
    private final byte[] payload=new byte[SIZE];
    private final boolean stop;
    private long bytes;
    private int opened;

    PasteStreamTest(boolean stop){
        this.stop=stop;
        for(int i=0;i<SIZE;i++)payload[i]=(byte)(i*111);
    }

    InputStream open(int i){
        opened++;
        if(stop&&i==1)cancelled=true;
        return new ByteArrayInputStream(i==0?payload:new byte[0]);
    }

    void progress(int i,long done,long total,long rate){
        if(done<bytes || done>SIZE)throw new AssertionError("progress went backwards");
        bytes=done;
    }

    void run(boolean local,InputStream in,OutputStream out)throws Exception {
        String json="[{\"name\":\"中文 1.png\",\"size\":"+SIZE+"},{\"name\":\"中文 1.png\"}]";
        String text;
        try{
            text=copy(json,local,in,out);
        }catch(IOException e){
            if(stop&&cancelled&&opened==2)return;
            throw e;
        }
        if(stop || bytes!=SIZE)throw new AssertionError("committed incomplete batch");
        String[] files=text.split(" ");
        Path one=Path.of(files[0]),two=Path.of(files[1]);
        if(!one.endsWith("中文_1.png")||!two.endsWith("2-中文_1.png")||
                !Arrays.equals(payload,Files.readAllBytes(one))||Files.size(two)!=0)
            throw new AssertionError("bad clipboard data");
        Files.delete(one);Files.delete(two);Files.delete(one.getParent());
    }

    public static void main(String[] args)throws Exception{
        Path prefix=Files.createTempDirectory("termux-test");
        Path dir=Files.createDirectory(prefix.resolve("tmp"));
        for(boolean stop:new boolean[]{false,true}){
            Process server=new ProcessBuilder(args[0],"-e","-l","VERBOSE").start();
            try(OutputStream out=server.getOutputStream()){
                new PasteStreamTest(stop).run(false,server.getInputStream(),out);
            }
            if(!server.waitFor(5,TimeUnit.SECONDS))throw new AssertionError("server stuck");
            String log=new String(server.getErrorStream().readAllBytes(),StandardCharsets.UTF_8);
            if(stop&&!log.contains("rmdir"))throw new AssertionError("missing SFTP cleanup: "+log);
            Process[] helper=new Process[1];
            try(TermuxSession term=new TermuxSession(new TermuxSession.Events(){
                public void launch(int port,String secret)throws IOException{
                    ProcessBuilder build=new ProcessBuilder(args[1],Integer.toString(port));
                    build.environment().put("PREFIX",prefix.toString());
                    helper[0]=build.start();
                    try(OutputStream out=helper[0].getOutputStream()){
                        out.write(secret.getBytes(StandardCharsets.US_ASCII));
                    }
                }
                public void connected(){throw new AssertionError();}
                public void data(byte[] bytes){throw new AssertionError();}
                public void ended(String error){throw new AssertionError();}
            });Socket socket=term.fileSocket()){
                new PasteStreamTest(stop).run(true,socket.getInputStream(),socket.getOutputStream());
            }
            if(!helper[0].waitFor(5,TimeUnit.SECONDS)||(helper[0].exitValue()==0)==stop)
                throw new AssertionError("wrong helper exit");
            try(var files=Files.list(dir)){
                if(files.findAny().isPresent())throw new AssertionError("partial files left behind");
            }
        }
        Files.delete(dir);Files.delete(prefix);
        System.out.println("SFTP and Termux JNI round trips + cancellation OK");
    }
}
