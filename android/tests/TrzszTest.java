package io.pico.android;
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
        void awaitIdle()throws InterruptedException{
            check(done.await(3,TimeUnit.SECONDS),"finish callback timed out");
            long until=System.nanoTime()+TimeUnit.SECONDS.toNanos(2);
            while(receiver.busy()&&System.nanoTime()<until)Thread.sleep(1);
            check(!receiver.busy(),"session did not release input");
        }
        void begin(String name)throws Exception{
            feed("::TRZSZ:TRANSFER:S:1.2.1:0000000401200:31\r\n#CFG:"+encoded("{\"protocol\":1}")+"\n#NUM:1\n#NAME:"+encoded(name)+"\n#SIZE:4\n");
        }
    }
    static void cancellationDuringRead() throws Exception {
        CountDownLatch reading=new CountDownLatch(1),closing=new CountDownLatch(1),release=new CountDownLatch(1);
        List<String> sent=new CopyOnWriteArrayList<>();
        Probe p=new Probe(){
            public void send(byte[] b){sent.add(new String(b,UTF_8));}
            public Trzsz.Upload upload(){
                return new Trzsz.Upload("item",4,new InputStream(){
                    public int read()throws IOException{
                        reading.countDown();
                        await(closing);
                        throw new IOException("provider cancelled");
                    }
                    public void close()throws IOException{
                        closing.countDown();
                        await(release);
                    }
                    void await(CountDownLatch latch)throws IOException{
                        try{if(!latch.await(4,TimeUnit.SECONDS))throw new IOException("timed out");}
                        catch(InterruptedException e){throw new InterruptedIOException();}
                    }
                });
            }
        };
        String input="::TRZSZ:TRANSFER:R:1.2.1:0000000401200:31\r\n#CFG:"+encoded("{}")+
                "\n#SUCC:1\n#SUCC:"+encoded("item")+"\n#SUCC:4\n";
        String prompt="\033[32m终端\033[0m $ ";
        ExecutorService reader=Executors.newSingleThreadExecutor();
        try{
            Future<?> read=reader.submit(()->p.feed(input+prompt));
            check(reading.await(2,TimeUnit.SECONDS),"upload did not reach read");
            p.receiver.cancel();
            check(closing.await(2,TimeUnit.SECONDS),"blocked read prevented close");
            read.get(2,TimeUnit.SECONDS);
            check(p.receiver.busy(),"released input before pending cancellation reply");
            String tail="ready\n::TRZSZ:TRANSFER:S:1.2.1:0000000401201:31\r\n$ ";
            reader.submit(()->p.feed(tail)).get(2,TimeUnit.SECONDS);
            check(p.display.toString(UTF_8).equals(prompt+tail),"cleanup consumed terminal data");
            check(sent.size()==4,"second transfer entered during close");
            release.countDown();
            p.awaitIdle();
            check(sent.size()==5&&sent.get(4).startsWith("#fail:"),"missing or duplicate final reply");
        }finally{
            release.countDown();p.receiver.close();reader.shutdownNow();
        }
        System.out.println("PASS blocked provider, atomic cancellation, prompt and following data");
    }
    static void ownership() throws Exception {
        AtomicInteger replies=new AtomicInteger();
        Probe p=new Probe(){
            public void send(byte[] bytes){replies.incrementAndGet();}
        };
        String marker="::TRZSZ:TRANSFER:S:1.2.1:0000000401255:31\r\n";
        p.feed("::TRZSZ:TRANS");
        p.receiver.setOwner(false);
        p.feed(marker);
        check(!p.receiver.busy()&&p.display.toString(UTF_8).equals(marker)&&replies.get()==0,
                "a passive viewer handled a marker");
        p.receiver.setOwner(true);
        p.feed("FER:S:1.2.1:0000000401200:31\r\n");
        check(!p.receiver.busy(),"old probe survived handoff");
        p.begin("file");
        check(p.picks==1&&p.receiver.busy(),"owner cannot transfer");
        p.feed("#DATA:partial");
        int sent=replies.get();
        p.receiver.setOwner(false);
        p.awaitIdle();
        p.feed("viewer$ ");
        check(p.error.isEmpty()&&replies.get()==sent&&p.display.toString(UTF_8).endsWith("viewer$ "),
                "lost ownership sent a final reply or swallowed output");
        p.receiver.setOwner(true);
        p.feed(marker);
        check(p.receiver.busy()&&replies.get()==sent+1,"regaining ownership did not re-enable markers");
        p.feed("#EXIT:"+encoded("Stopped")+"\n");
        check(!p.receiver.busy(),"regained session failed to finish");
        p.receiver.close();
        System.out.println("PASS passive viewer, handoff, prompt and regain");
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
        cancel.awaitIdle();
        check(cancel.error.contains("取消"),"cancel blocked");
        Probe close=new Probe();close.begin("file");close.receiver.close();
        close.awaitIdle();
        System.out.println("PASS console, path rejection, invalid digest, length overrun, cancel and close");
    }
    public static void main(String[] args)throws Exception{
        cancellationDuringRead();
        ownership();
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
