package io.pico.android;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;

import java.io.File;
import java.io.IOException;

/** Termux's documented RUN_COMMAND service, invoked only from a user-requested local tab. */
final class TermuxLauncher {
    static final String PERMISSION = "com.termux.permission.RUN_COMMAND";
    private static final ComponentName COMPONENT =
            new ComponentName("com.termux", "com.termux.app.RunCommandService");
    private static final String ACTION = "com.termux.RUN_COMMAND";
    private TermuxLauncher() {}

    static boolean installed(Context context) {
        try {
            return context.getPackageManager().getServiceInfo(COMPONENT, 0).exported;
        } catch (PackageManager.NameNotFoundException | SecurityException ignored) {
            return false;
        }
    }

    static void start(Context context, int port, String credentials) throws IOException {
        File helper = new File(context.getApplicationInfo().nativeLibraryDir, "libpicotermux.so");
        if (!helper.canExecute()) throw new IOException("Missing PTY helper");
        // No user-controlled shell code, no secrets in argv. Keep Termux's environment
        // and use positional arguments even when the APK path contains metacharacters.
        Intent intent = new Intent(ACTION).setComponent(COMPONENT)
                .putExtra(ACTION + "_PATH", "/data/data/com.termux/files/usr/bin/bash")
                .putExtra(ACTION + "_ARGUMENTS", new String[]{"--noprofile", "--norc", "-c",
                        "exec \"$1\" \"$2\"", "pico", helper.getAbsolutePath(), Integer.toString(port)})
                .putExtra(ACTION + "_BACKGROUND_CUSTOM_LOG_LEVEL", "0")
                .putExtra(ACTION + "_STDIN", credentials)
                .putExtra(ACTION + "_COMMAND_LABEL", "pico · 本机终端")
                .putExtra(ACTION + "_BACKGROUND", true);
        // A cold Termux process cannot receive a plain background service start
        // on recent Android. RunCommandService posts its own foreground notification.
        if (context.startForegroundService(intent) == null) throw new IOException("Termux unavailable");
    }
}
