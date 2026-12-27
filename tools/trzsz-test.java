package dev.relay.ssh;
import java.nio.file.*;
import java.io.*;
import java.util.*;
import java.util.concurrent.*;
import java.util.zip.DeflaterOutputStream;
import static java.nio.charset.StandardCharsets.UTF_8;
import java.util.concurrent.atomic.*;

class TrzszTest {
    static void check(boolean value,String why) { if (!value) throw new AssertionError(why); }
    static void transfer(Path base, boolean upload, int size, boolean cancel, int split) throws Exception {
        String name="测试 文件.bin";
        Path dir=Files.createTempDirectory(base,"test-"), in=Files.createDirectory(dir.resolve("source")), out=Files.createDirectory(dir.resolve("dest"));
        byte[] payload=new byte[size]; new Random(54).nextBytes(payload);
        Path input=Files.write(in.resolve(name),payload), output=out.resolve(name);
        ProcessBuilder pb=upload?new ProcessBuilder("trz","-q",out.toString()):new ProcessBuilder("tsz","-q",input.toString());
        Process p=pb.redirectError(ProcessBuilder.Redirect.DISCARD).start();
        ByteArrayOutputStream display=new ByteArrayOutputStream();
        AtomicInteger finishes=new AtomicInteger();
        String[] status={""};
        Trzsz tr=new Trzsz(new Trzsz.Listener(){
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
            public Trzsz.Upload upload()throws IOException{
                check(upload,"unexpected upload");
                return cancel?null:new Trzsz.Upload(name,size,Files.newInputStream(input));
            }
            public void progress(String n,long progress,long total){check(n.equals(name)&&progress<=total&&total==size,"invalid progress");}
            public void finished(boolean ok,String detail){finishes.incrementAndGet(); status[0]=ok?"ok":detail;}
        });
        ScheduledExecutorService timer=Executors.newSingleThreadScheduledExecutor();
        timer.schedule(p::destroyForcibly,15,TimeUnit.SECONDS);
        try{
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
            check(stdout.endsWith("READY$ ")&&!stdout.contains("#DATA:")&&!stdout.contains("::TRZSZ:"),"bad shell return");
            System.out.println("PASS "+(upload?"trz":"tsz")+" size="+size+" split="+split+" cancel="+cancel);
        } finally { tr.close(); p.destroyForcibly(); timer.shutdownNow(); }
    }
    static String encoded(String value) throws IOException {
        ByteArrayOutputStream out=new ByteArrayOutputStream();
        try(DeflaterOutputStream z=new DeflaterOutputStream(out)){z.write(value.getBytes(UTF_8));}
        return Base64.getEncoder().encodeToString(out.toByteArray());
    }
    static class Probe implements Trzsz.Listener {
        final ByteArrayOutputStream display=new ByteArrayOutputStream();
        final CountDownLatch done=new CountDownLatch(1);
        final Trzsz receiver=new Trzsz(this);
        int picks,calls;
        String error;
        public void terminal(byte[] b){calls++;display.write(b,0,b.length);}
        public void send(byte[] b){}
        public OutputStream receive(String name,long n){picks++;return new ByteArrayOutputStream();}
        public Trzsz.Upload upload(){throw new AssertionError("unexpected upload");}
        public void finished(boolean ok,String detail){check(!ok,"unexpected success");error=detail;done.countDown();}
        public void progress(String name,long current,long total){}
        void feed(String s){receiver.feed(s.getBytes(UTF_8));}
        void begin(String name)throws Exception{
            feed("::TRZSZ:TRANSFER:S:1.2.1:0000000401200:31\r\n#CFG:"+encoded("{\"protocol\":1}")+"\n#NUM:1\n#NAME:"+encoded(name)+"\n#SIZE:4\n");
        }
    }
    static void negative()throws Exception{
        Probe plain=new Probe();
        String text="提示: : ::TRZSZ:NOT_A_FILE:1.0.0\r\nuser@host:~$ Password:";
        for(byte b:text.getBytes(UTF_8))plain.receiver.feed(new byte[]{b});
        check(text.equals(plain.display.toString(UTF_8)),"plain console modified");
        Probe timestamps=new Probe();
        String log="20:23:51.000 ::1 src/main.java:53:1: message\n".repeat(500);
        timestamps.feed(log);
        check(timestamps.calls==1&&timestamps.display.toString(UTF_8).equals(log),"split ordinary output");
        Probe mux=new Probe();
        mux.feed("::TRZSZ:TRANSFER:S:1.2.1:9837402376320:40337\r\n");
        mux.feed("\033[?25l\033[27d[trzsz] 20:20\033[?25h\033[3;1H#CFG:"+encoded("{\"tmux_output_junk\":true}")+"\n");
        mux.feed("\033[3;1H#NUM:1\n#NAME:"+encoded("sample")+"\n#SIZE:5\n");
        check(mux.picks==1&&mux.receiver.busy(),"tmux prefix noise");
        mux.feed("#fail:"+encoded("Stopped")+"\n");
        check(!mux.receiver.busy(),"remote failure");
        for(String name:List.of("../file","file/dir","a\\b", ".", "..", "/tmp/file","abc\r","x\u202Ey")){
            Probe p=new Probe();p.begin(name);
            check(p.error!=null&&p.picks==0&&!p.receiver.busy(),"unsafe file accepted");
        }
        Probe bad=new Probe();bad.begin("file");
        bad.feed("#DATA:"+encoded("abcd")+"\n#MD5:"+encoded("0123456789abcdef")+"\nPROMPT$ ");
        check(bad.picks==1&&bad.error.contains("校验")&&bad.display.toString(UTF_8).endsWith("PROMPT$ "),"bad digest or prompt restore");
        Probe huge=new Probe();huge.begin("file");
        huge.feed("#DATA:"+encoded("short".repeat(10000))+"\n");
        check(huge.error!=null&&!huge.receiver.busy(),"accepted excessive bytes");
        Probe cancel=new Probe();cancel.begin("file");cancel.receiver.cancel();
        check(cancel.done.await(3,TimeUnit.SECONDS)&&!cancel.receiver.busy()&&cancel.error.contains("取消"),"cancel blocked");
        Probe close=new Probe();close.begin("file");close.receiver.close();
        check(close.done.await(3,TimeUnit.SECONDS)&&!close.receiver.busy(),"close blocked");
        System.out.println("PASS console, path rejection, invalid digest, length overrun, cancel and close");
    }
    public static void main(String[] args)throws Exception{
        negative();
        Path d=Path.of(args[0]);
        for(boolean direction: new boolean[]{false,true}){
            transfer(d,direction,65372,false,1);
            transfer(d,direction,0,false,7);
            transfer(d,direction,2405000,false,8192);
            transfer(d,direction,123,true,3);
        }
    }
}
