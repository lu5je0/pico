package dev.relay.ssh;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.function.Consumer;

/** Decode only the opt-in Relay 1.3.1 viewport records, before VT or file
 * transfer parsing. Normal terminal, UTF-8 and image bytes stay byte-for-byte. */
final class RelayViewport {
    static final int MAX_COLS=512,MAX_ROWS=256;
    private static final byte[] PREFIX="\033]777;PawSSH;size;".getBytes(StandardCharsets.US_ASCII);
    private final byte[] pending=new byte[PREFIX.length+10]; // 512;256;1 BEL
    private int used;
    interface Resize { void apply(int columns,int rows,boolean owner); }
    private final Consumer<byte[]> output;
    private final Resize resize;

    RelayViewport(Consumer<byte[]> output,Resize resize){this.output=output;this.resize=resize;}

    static float fit(int width,int height,int virtualWidth,int virtualHeight){
        return Math.min(1f,Math.min((float)width/virtualWidth,(float)height/virtualHeight));
    }

    // Called by a single SSH reader. No copies for ordinary chunks, including
    // ANSI CSI, OSC hyperlinks and Kitty APC packets unrelated to our prefix.
    void feed(byte[] data){
        int pos=0;
        while(pos<data.length){
            if(used==0){
                int start=pos;
                while(pos<data.length){
                    if(data[pos]==27){
                        int len=Math.min(PREFIX.length,data.length-pos);
                        int i=1;
                        while(i<len&&data[pos+i]==PREFIX[i])i++;
                        if(i==len)break;
                    }
                    pos++;
                }
                if(pos>start)output.accept(pos-start==data.length?data:Arrays.copyOfRange(data,start,pos));
                if(pos==data.length)return;
            }
            byte b=data[pos];
            if(used<PREFIX.length?b!=PREFIX[used]:b!=7&&(b!=';'&&(b<'0'||b>'9'))){
                flush(); // Retry at the same position in case b starts a new record.
                continue;
            }
            pending[used++]=b;
            pos++;
            if(b==7){
                if(!decode())flush();
                else used=0;
            }else if(used==pending.length)flush();
        }
    }
    private void flush(){
        output.accept(Arrays.copyOf(pending,used));
        used=0;
    }
    private boolean decode(){
        int cols=0,value=0,digits=0;
        for(int i=PREFIX.length;i<used-1;i++){
            int c=pending[i];
            if(c==';'){
                if(value==0)return false;
                if(cols==0){
                    if(value>MAX_COLS)return false;
                    cols=value;
                    value=digits=0;
                }else{
                    if(value>MAX_ROWS||i+3!=used)return false;
                    int flag=pending[i+1];
                    if(flag!='0'&&flag!='1')return false;
                    resize.apply(cols,value,flag=='1');
                    return true;
                }
            }else{
                if(++digits>3||digits==1&&c=='0')return false;
                value=value*10+c-'0';
            }
        }
        return false;
    }
}
