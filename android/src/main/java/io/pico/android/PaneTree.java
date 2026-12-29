package io.pico.android;

import java.util.ArrayList;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONObject;
import org.json.JSONException;

/** JNI view bindings only. Rust owns tree edits, ordering and path encoding.
 * Indices in a response refer to the input handles, including any new pane. */
final class PaneTree<T> {
    final ArrayList<T> panes=new ArrayList<>();
    final JSONArray paths=new JSONArray();
    final JSONObject root;
    final List<T> handles;
    private PaneTree(List<T> input,String op,JSONArray args) throws JSONException {
        handles=new ArrayList<>(input);
        String data=RelaySessions.splitPlan(new JSONObject().put(op,args).toString());
        if(data==null)throw new JSONException("无效分屏布局");
        JSONArray result=new JSONArray(data);
        root=result.getJSONObject(0);
        JSONArray ordered=result.getJSONArray(1);
        for(int i=0;i<ordered.length();i++){
            JSONArray pair=ordered.getJSONArray(i);
            panes.add(input.get(pair.getInt(0)));
            paths.put(pair.getString(1));
        }
    }
    static List<JSONObject> groups(JSONArray rows) throws JSONException {
        String result=RelaySessions.splitPlan(new JSONObject().put("groups",rows).toString());
        if(result==null)throw new JSONException("无法解析会话分组");
        JSONArray groups=new JSONArray(result);
        ArrayList<JSONObject> list=new ArrayList<>();
        for(int i=0;i<groups.length();i++)list.add(groups.getJSONObject(i));
        return list;
    }
    static <T> PaneTree<T> restore(List<T> panes,JSONArray paths) throws JSONException {
        return new PaneTree<>(panes,"restore",paths);
    }
    PaneTree<T> split(T at,T next,boolean across) throws JSONException {
        ArrayList<T> input=new ArrayList<>(panes);
        input.add(next);
        return new PaneTree<>(input,"split",new JSONArray().put(paths).put(panes.indexOf(at)).put(across));
    }
    PaneTree<T> remove(T at) throws JSONException {
        PaneTree<T> updated=new PaneTree<>(panes,"close",new JSONArray().put(paths).put(panes.indexOf(at)));
        // Response leaf indices refer to input positions. Release the dead view.
        updated.handles.set(panes.indexOf(at),null);
        return updated;
    }
    PaneTree<T> resize(JSONArray branch,double ratio) throws JSONException {
        return new PaneTree<>(panes,"resize",new JSONArray().put(paths).put(branch).put(ratio));
    }
}
