package io.pico.android;

import android.graphics.Rect;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.LayerDrawable;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.widget.*;
import java.util.Arrays;
import static io.pico.android.Ui.*;

/** The Chinese layout reuses the two shortcut rows, so QWERTY never jumps during composition. */
final class CandidatePanel extends LinearLayout {
    private static final int PINYIN_SP=14, CANDIDATE_SP=19, EXPANDED_ROW_DP=48;
    private static final String[] SYMBOLS={"，","。","？","！","、","：","；","…","「","」","（","）","《","》","“","”","—","·"};
    private final Ui ui;
    private final KeyHaptics haptics;
    private final KeyboardView.Listener listener;
    private final TextView composing,expand;
    private final FrameLayout choices;
    private final int highlightHeight;
    private float pinyinCenter;
    private String[] words = {};
    private boolean expanded, punctuation;
    private int barHeight;

    CandidatePanel(Ui ui, KeyHaptics haptics, KeyboardView.Listener listener) {
        super(ui);
        this.ui=ui;this.haptics=haptics;this.listener=listener;
        setOrientation(VERTICAL);
        setClickable(true);
        setBackgroundColor(0xff1a1a19);
        // Reserve the same space even when Rime temporarily has no candidates.
        TextView sample=ui.name("",CANDIDATE_SP,FG);
        sample.setTypeface(Typeface.DEFAULT_BOLD);
        highlightHeight=Math.max(ui.dp(36),sample.getLineHeight()+ui.dp(8));
        composing=ui.name("",PINYIN_SP,DIM);
        composing.setEllipsize(TextUtils.TruncateAt.START);
        ui.pad(composing,9,0);
        ui.add(this,composing,-1,23);
        choices=new FrameLayout(ui);
        LinearLayout row=ui.row();
        ui.fill(row,choices);
        expand=ui.link("⌄",()->{
            haptics.press(this);
            expanded=!expanded;
            render(true);
        });
        expand.setTextSize(21);
        expand.setTextColor(FG);
        ui.add(row,expand,42,-1);
        ui.fill(this,row);
    }
    boolean expanded(){return expanded;}
    void collapse(){if(expanded){expanded=false;render(false);}}
    void update(String text,String[] terms){
        composing.setText(text);
        boolean symbols=text.isEmpty()&&terms.length==0;
        String[] items=symbols?SYMBOLS:terms;
        if(Arrays.equals(items,words)&&symbols==punctuation&&!expanded)return;
        punctuation=symbols;
        words=items;
        boolean moving=expanded;
        expanded=false;
        render(moving);
    }
    void resize(int height) {
        if (barHeight==height)return;
        barHeight=height;
        composing.getLayoutParams().height=Math.min(ui.dp(25),height/3);
        // Two 32 dp shortcut rows make up the normal candidate bar.
        float scale=Math.min(1f,height/(float)ui.dp(64));
        composing.setTextSize(Math.max(9,PINYIN_SP*scale));
        // A fixed ascender and baseline keep the line still as descenders appear.
        Rect bounds=new Rect();
        composing.getPaint().getTextBounds("hi",0,2,bounds);
        pinyinCenter=bounds.exactCenterY();
    }
    @Override protected void onLayout(boolean changed,int left,int top,int right,int bottom){
        super.onLayout(changed,left,top,right,bottom);
        // The first candidate's visible highlight starts below its touch target.
        int rowHeight=expanded?ui.dp(EXPANDED_ROW_DP):choices.getHeight();
        int inset=Math.max(0,rowHeight-highlightHeight)/2;
        int visibleTop=composing.getBottom()+inset;
        composing.setTranslationY(Math.round(visibleTop*.5f-composing.getBaseline()-pinyinCenter));
    }
    // Size the highlight independently of the full-height touch target.
    private void highlight(TextView key){
        LayerDrawable bg=new LayerDrawable(new Drawable[]{ui.rounded(0xff2d392b,8)});
        int inset=ui.dp(3);
        bg.setLayerInset(0,inset,0,inset,0);
        bg.setLayerHeight(0,highlightHeight);
        bg.setLayerGravity(0,Gravity.FILL_HORIZONTAL|Gravity.CENTER_VERTICAL|Gravity.CLIP_VERTICAL);
        key.setBackground(bg);
    }
    private void render(boolean animate){
        choices.removeAllViews();
        expand.setText(expanded?"⌃":"⌄");
        expand.setVisibility(words.length==0?INVISIBLE:VISIBLE);
        expand.setContentDescription(expanded?"收起候选":"展开候选");
        LinearLayout list=expanded?ui.col():ui.row();
        if(expanded){
            ScrollView scroll=ui.scroller(list);
            choices.addView(scroll,new FrameLayout.LayoutParams(-1,-1));
        }else{
            HorizontalScrollView scroll=new HorizontalScrollView(ui);
            scroll.setHorizontalScrollBarEnabled(false);
            scroll.addView(list,new HorizontalScrollView.LayoutParams(-2,-1));
            choices.addView(scroll,new FrameLayout.LayoutParams(-1,-1));
        }
        LinearLayout row=list;
        int count=expanded?words.length:Math.min(12,words.length);
        int cols=3;
        if(expanded)for(String s:words)if(s.length()>5){cols=2;break;}
        for(int i=0;i<count;i++){
            if(expanded && i%cols==0){row=ui.row();ui.add(list,row,-1,EXPANDED_ROW_DP);}
            String word=words[i];
            int index=i;
            boolean first=i==0&&!punctuation;
            TextView key=ui.name(word,punctuation?(expanded?17:20):CANDIDATE_SP,first?GREEN:FG);
            key.setMinWidth(ui.dp(43));
            // Centering a single glyph in the 43 dp touch target shifts it
            // sideways when a second glyph makes the word wider than that target.
            boolean inlineWord=!expanded&&!punctuation;
            key.setGravity(inlineWord?Gravity.START|Gravity.CENTER_VERTICAL:Gravity.CENTER);
            ui.pad(key,expanded?5:inlineWord?12:10,0);
            if(first)key.setTypeface(Typeface.DEFAULT_BOLD);
            ui.action(key,()->{
                haptics.press(this);
                if(punctuation)listener.key(word,false,false,false);
                else listener.choose(index,word);
                collapse();
            });
            if(first)highlight(key);
            if(expanded)ui.fill(row,key);else ui.add(row,key,-2,-1);
        }
        if(expanded&&count%cols!=0)for(int i=count%cols;i<cols;i++)ui.fill(row,new Space(ui));
        if(animate)ui.enter(choices,expanded?12:-8,150);
        requestLayout();
    }
}
