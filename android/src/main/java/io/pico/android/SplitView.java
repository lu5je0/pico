package io.pico.android;

import android.graphics.drawable.GradientDrawable;
import android.view.*;
import android.widget.*;
import org.json.*;
import java.util.function.Function;

/** Bind a Rust layout to native surfaces. Only dividers consume drag events. */
final class SplitView<T> {
    interface Resize { float update(JSONArray path,double value,boolean finished); }
    final Ui ui;
    final PaneTree<T> tree;
    final Function<T,View> mount;
    final Resize resize;
    SplitView(Ui ui,PaneTree<T> tree,Function<T,View> mount,Resize resize){
        this.ui=ui;this.tree=tree;this.mount=mount;this.resize=resize;
    }
    View build(){
        try{return build(tree.root,new JSONArray());}
        catch(JSONException e){throw new IllegalStateException("分屏数据不完整",e);}
    }
    private View build(JSONObject node,JSONArray path) throws JSONException {
        if(node.has("Leaf"))return mount.apply(tree.handles.get(node.getInt("Leaf")));
        JSONObject pair=node.getJSONObject("Split");
        boolean across=pair.getBoolean("vertical");
        float f=(float)pair.getDouble("fraction");
        LinearLayout row=new LinearLayout(ui);
        row.setOrientation(across?LinearLayout.HORIZONTAL:LinearLayout.VERTICAL);
        LinearLayout.LayoutParams a=params(across,f),b=params(across,1-f);
        row.addView(build(pair.getJSONObject("left"),new JSONArray(path.toString()).put(false)),a);
        FrameLayout handle=new FrameLayout(ui);
        handle.setBackgroundColor(Ui.LINE);
        View grip=new View(ui);
        GradientDrawable bar=new GradientDrawable();
        bar.setCornerRadius(ui.dp(2));bar.setColor(Ui.DIM);grip.setBackground(bar);
        grip.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        handle.addView(grip,new FrameLayout.LayoutParams(ui.dp(across?2:26),ui.dp(across?26:2),Gravity.CENTER));
        handle.setContentDescription(across?"左右分屏分隔条":"上下分屏分隔条");
        int gap=ui.dp(7);
        row.addView(handle,across?gap:-1,across?-1:gap);
        row.addView(build(pair.getJSONObject("right"),new JSONArray(path.toString()).put(true)),b);
        handle.setOnTouchListener(new View.OnTouchListener(){
            float start,base;
            boolean moved;
            public boolean onTouch(View view,MotionEvent e){
                float point=across?e.getRawX():e.getRawY();
                int span=(across?row.getWidth():row.getHeight())-gap;
                if(span<=0)return true;
                switch(e.getActionMasked()){
                    case MotionEvent.ACTION_DOWN:
                        start=point;base=a.weight;moved=false;return true;
                    case MotionEvent.ACTION_MOVE:
                        if(!moved&&Math.abs(point-start)<ui.dp(2))return true;
                        moved=true;
                        a.weight=resize.update(path,base+(point-start)/span,false);
                        break;
                    case MotionEvent.ACTION_UP:
                    case MotionEvent.ACTION_CANCEL:
                        if(!moved)return true;
                        a.weight=resize.update(path,e.getActionMasked()==MotionEvent.ACTION_UP?a.weight:base,true);
                        break;
                    default:return true;
                }
                b.weight=1-a.weight;row.requestLayout();return true;
            }
        });
        return row;
    }
    private static LinearLayout.LayoutParams params(boolean across,float fraction){
        return new LinearLayout.LayoutParams(across?0:-1,across?-1:0,fraction);
    }
}
