package io.pico.android;

import android.text.Editable;
import android.text.InputType;
import android.view.KeyEvent;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;

/** Per-editor composition buffer. Terminal output is never copied into the IME. */
final class TerminalInput extends BaseInputConnection {
    private final TerminalView view;
    private boolean active=true;

    TerminalInput(TerminalView view, EditorInfo info) {
        super(view,true);
        this.view=view;
        info.inputType=InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        info.imeOptions=EditorInfo.IME_ACTION_NONE | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                | EditorInfo.IME_FLAG_NO_FULLSCREEN | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING;
        info.initialSelStart=info.initialSelEnd=0;
    }
    void detach(){
        if(!active)return;
        active=false;
        view.preedit("");
    }
    @Override public void closeConnection(){
        detach();
        super.closeConnection();
    }
    @Override public boolean setComposingText(CharSequence text,int position){
        if(!active)return false;
        super.setComposingText(text,position);
        view.preedit(getEditable().toString());
        return true;
    }
    private boolean flush(){
        Editable e=getEditable();
        String text=e.toString();
        e.clear();
        view.preedit("");
        if(!text.isEmpty())view.commit(text);
        return true;
    }
    @Override public boolean finishComposingText(){
        if(!active)return false;
        super.finishComposingText();
        return flush();
    }
    @Override public boolean commitText(CharSequence text,int position){
        if(!active)return false;
        super.commitText(text,position);
        return flush();
    }
    @Override public boolean sendKeyEvent(KeyEvent event){
        if(!active)return false;
        if(event.getAction()==KeyEvent.ACTION_DOWN)
            return view.onKeyDown(event.getKeyCode(),event);
        return event.getAction()==KeyEvent.ACTION_UP;
    }
    @Override public boolean performEditorAction(int action){
        if(!active)return false;
        if(getEditable().length()>0)return finishComposingText();
        view.key("Enter",false,false,false);
        return true;
    }
    @Override public boolean deleteSurroundingTextInCodePoints(int before,int after){
        return deleteSurroundingText(before,after);
    }
    @Override public boolean deleteSurroundingText(int before,int after){
        if(!active||before<0||after<0||before>1024||after>1024)return false;
        if(getEditable().length()!=0){
            super.deleteSurroundingText(before,after);
            view.preedit(getEditable().toString());
            return true;
        }
        for(int i=0;i<before;i++)view.key("Backspace",false,false,false);
        for(int i=0;i<after;i++)view.key("Delete",false,false,false);
        return true;
    }
}
