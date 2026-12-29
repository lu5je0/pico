package io.pico.android;
import java.nio.file.*;
import java.io.*;
import java.util.*;
import java.util.concurrent.*;

import static java.nio.charset.StandardCharsets.UTF_8;
import java.util.concurrent.atomic.*;

class ZmodemTest {
    static void check(boolean value,String why) { if (!value) throw new AssertionError(why); }
    static void transfer(Path base, boolean upload, int size, boolean cancel, int split) throws Exception {
        String name="测试 文件.bin";
        Path dir=Files.createTempDirectory(base,"test-"), in=Files.createDirectory(dir.resolve("source")), out=Files.createDirectory(dir.resolve("dest"));
        byte[] payload=new byte[size]; new Random(54).nextBytes(payload);
        Path input=Files.write(in.resolve(name),payload), output=out.resolve(name);
        ProcessBuilder pb=upload?new ProcessBuilder("rz","-q").directory(out.toFile()):new ProcessBuilder("sz","-q",name).directory(in.toFile());
        Process p=pb.redirectError(ProcessBuilder.Redirect.DISCARD).start();
        ByteArrayOutputStream display=new ByteArrayOutputStream();
        AtomicInteger finishes=new AtomicInteger();
        String[] status={""};
        Zmodem tr=new Zmodem(new Zmodem.Listener(){
            public void terminal(byte[] data){display.write(data,0,data.length);}
            public void send(byte[] data){
                try {p.getOutputStream().write(data);p.getOutputStream().flush();}
                catch(IOException e){throw new UncheckedIOException(e);}
            }
            public OutputStream receive(String n, long length)throws IOException{
                check(!upload&&n.equals(name)&&length==size,"receive metadata");
                if(cancel)return null;
                return Files.newOutputStream(output,StandardOpenOption.CREATE_NEW,StandardOpenOption.WRITE);
            }
            public Zmodem.Upload upload()throws IOException{
                check(upload,"unexpected upload");
                return cancel?null:new Zmodem.Upload(name,size,Files.newInputStream(input));
            }
            public void progress(String n,long progress,long total){check(n.equals(name)&&progress<=total&&total==size,"invalid progress");}
            public void finished(boolean ok,String detail){finishes.incrementAndGet(); status[0]=ok?"ok":detail;}
        });
        ScheduledExecutorService timer=Executors.newSingleThreadScheduledExecutor();
        timer.schedule(p::destroyForcibly,15,TimeUnit.SECONDS);
        try{
            for (int i=1;i<=4;i++) {
                tr.feed(new byte[]{'*'});
                check(display.size()==i,"star echo delayed");
            }
            tr.feed(new byte[]{' '});
            check(display.toString("UTF-8").equals("**** "),"duplicate star echo");
            display.reset();
            byte[] buffer=new byte[16384];
            int n;
            while((n=p.getInputStream().read(buffer))!=-1) {
                for (int i=0;i<n;i+=split) tr.feed(Arrays.copyOfRange(buffer,i,Math.min(i+split,n)));
            }
            check(p.waitFor()==0||cancel,"exit "+p.exitValue()+" status "+status[0]);
            check(!tr.busy()&&finishes.get()==1,"finish count "+finishes.get());
            check(cancel?!status[0].equals("ok"):status[0].equals("ok"),"wrong transfer status: "+status[0]);
            if(!cancel)check(Arrays.equals(payload,Files.readAllBytes(output)),"content mismatch");
            else check(!Files.exists(output),"cancelled file written");
            tr.feed("READY$ ".getBytes());
            String stdout=display.toString("UTF-8");
            if (!cancel) check(!stdout.contains("\ufffd"),"leaked protocol bytes");
            check(stdout.endsWith("READY$ ")&&!stdout.contains("**\030B"),"bad shell return "+Arrays.toString(display.toByteArray()));
            System.out.println("PASS "+(upload?"rz":"sz")+" size="+size+" split="+split+" cancel="+cancel);
        } finally { tr.close(); p.destroyForcibly(); timer.shutdownNow(); }
    }
    public static void main(String[] args)throws Exception{
        for(boolean upload:new boolean[]{true,false}){
            transfer(Path.of(args[0]),upload,0,false,1);
            transfer(Path.of(args[0]),upload,1025,false,1);
            transfer(Path.of(args[0]),upload,1048577,false,4093);
            transfer(Path.of(args[0]),upload,1024,true,13);
        }
    }
}
