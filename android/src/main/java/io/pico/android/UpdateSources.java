package io.pico.android;

import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.text.InputType;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.LinearLayout;

import java.io.IOException;

import static io.pico.android.Ui.*;

/** APK and grammar updates always share one user-selected source. */
final class UpdateSources {
    private static final String DIRECTORY = "directory";
    private final Ui ui;
    private final SharedPreferences prefs;
    private UpdateFeed current = UpdateFeed.github(BuildConfig.RELEASES);

    UpdateSources(Ui ui) {
        this.ui = ui;
        prefs = ui.getSharedPreferences("update_sources", Context.MODE_PRIVATE);
        String saved = prefs.getString(DIRECTORY, "");
        if (!saved.isEmpty()) {
            try { current = UpdateFeed.transfer(saved); }
            catch (IOException invalid) { prefs.edit().remove(DIRECTORY).apply(); }
        }
    }

    UpdateFeed current() { return current; }

    void addRow(Runnable click) {
        LinearLayout row = ui.row();
        ui.pad(row, 5, 0);
        ui.fill(row, ui.heading("更新源", 15));
        ui.add(row, ui.name(current.isTransfer() ? "transfer" : "GitHub", 14, YELLOW), -2, -1);
        ui.gap(row, 4);
        ui.add(row, ui.icon("chev", null, SUBTLE, null), 20, 28);
        ui.action(row, click);
        ui.add(ui.sheetBody, row, -1, 44);
        ui.gap(ui.sheetBody, 5);
    }

    private void restore() {
        prefs.edit().remove(DIRECTORY).apply();
        current = UpdateFeed.github(BuildConfig.RELEASES);
    }

    void edit(Runnable changed) {
        LinearLayout form = ui.col();
        ui.pad(form, 22, 10);
        ui.add(form, ui.text("安装包和万象模型共用一个更新源。粘贴 transfer 分享链接或下载目录，留空使用 GitHub。", 14, FG), -1, -2);
        ui.label(form, "transfer 地址");
        EditText input = ui.input(current.isTransfer() ? current.directory() : "", "https://");
        input.setContentDescription("transfer 地址");
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI |
                InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        input.setImeOptions(EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        input.setTextSize(14);
        input.setSelectAllOnFocus(true);
        input.setBackground(ui.rounded(0xff393937, 10));
        ui.pad(input, 10, 0);
        ui.add(form, input, -1, 46);
        AlertDialog.Builder builder = new AlertDialog.Builder(ui).setTitle("更新源")
                .setView(ui.scroller(form)).setPositiveButton("保存并检查", null).setNegativeButton("取消", null);
        if (current.isTransfer()) builder.setNeutralButton("恢复 GitHub", (d,w) -> {
            restore();
            changed.run();
        });
        AlertDialog dialog = builder.show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String url = input.getText().toString().trim();
            if (url.isEmpty()) {
                restore();
            } else {
                try { current = UpdateFeed.transfer(url); }
                catch (IOException invalid) {
                    input.requestFocus();
                    input.setError(invalid.getMessage());
                    return;
                }
                prefs.edit().putString(DIRECTORY, current.directory()).apply();
            }
            dialog.dismiss();
            changed.run();
        });
    }
}
