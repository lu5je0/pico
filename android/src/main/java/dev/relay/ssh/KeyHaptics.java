package dev.relay.ssh;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.Build;
import android.os.CombinedVibration;
import android.os.VibrationAttributes;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;
import android.view.HapticFeedbackConstants;
import android.view.View;

/** One precomputed strike per key-down, shared between the keyboard and its preview. */
final class KeyHaptics {
    enum Feel {
        LIGHT("轻盈", 7, 142),
        CRISP("清脆", 9, 255),
        FIRM("扎实", 13, 255);

        final String label;
        final int duration, amplitude;
        Feel(String label, int duration, int amplitude) {
            this.label = label;
            this.duration = duration;
            this.amplitude = amplitude;
        }
    }

    private static final String PREF = "keyboardFeel";
    private final SharedPreferences settings;
    private final Runnable[] clicks = new Runnable[Feel.values().length];
    private Feel current = Feel.CRISP;

    KeyHaptics(Context context, SharedPreferences settings) {
        this.settings = settings;
        String saved = settings.getString(PREF, Feel.CRISP.name());
        for (Feel feel : Feel.values()) if (feel.name().equals(saved)) current = feel;
        if (Build.VERSION.SDK_INT >= 31) {
            VibratorManager manager = context.getSystemService(VibratorManager.class);
            if (manager != null && manager.getDefaultVibrator().hasVibrator()) {
                configureManager(manager);
                return;
            }
        }
        Vibrator device = context.getSystemService(Vibrator.class);
        if (device == null || !device.hasVibrator()) return;
        for (Feel feel : Feel.values()) {
            VibrationEffect effect = fallback(device, feel);
            clicks[feel.ordinal()] = () -> device.vibrate(effect);
        }
    }

    @android.annotation.TargetApi(31)
    private void configureManager(VibratorManager manager) {
        Vibrator device = manager.getDefaultVibrator();
        VibrationAttributes attributes = new VibrationAttributes.Builder()
                .setUsage(VibrationAttributes.USAGE_PHYSICAL_EMULATION).build();
        int click = VibrationEffect.Composition.PRIMITIVE_CLICK;
        int tick = VibrationEffect.Composition.PRIMITIVE_TICK;
        int[] duration = device.getPrimitiveDurations(click, tick);
        // Long primitives blur together during fast typing. Zero means unsupported.
        boolean shortClick = duration[0] > 0 && duration[0] <= 18;
        boolean shortTick = duration[1] > 0 && duration[1] <= 18;
        for (Feel feel : Feel.values()) {
            VibrationEffect effect;
            if (feel == Feel.LIGHT && shortTick) effect = primitive(tick, .55f);
            else if (feel == Feel.CRISP && shortClick) effect = primitive(click, .85f);
            else if (feel == Feel.CRISP && shortTick) effect = primitive(tick, 1f);
            else if (feel == Feel.FIRM && shortClick) effect = primitive(click, 1f);
            else effect = fallback(device, feel);
            CombinedVibration strike = CombinedVibration.createParallel(effect);
            clicks[feel.ordinal()] = () -> manager.vibrate(strike, attributes);
        }
    }

    @android.annotation.TargetApi(31)
    private static VibrationEffect primitive(int id, float scale) {
        return VibrationEffect.startComposition().addPrimitive(id, scale).compose();
    }

    private static VibrationEffect fallback(Vibrator device, Feel feel) {
        // Predefined effects can ring for 100 ms on vendors without a short primitive.
        return VibrationEffect.createOneShot(feel.duration,
                device.hasAmplitudeControl() ? feel.amplitude : VibrationEffect.DEFAULT_AMPLITUDE);
    }

    Feel current() { return current; }

    void select(Feel feel) {
        if (feel == current) return;
        current = feel;
        settings.edit().putString(PREF, feel.name()).apply();
    }

    void press(View key) {
        Runnable click = clicks[current.ordinal()];
        if (click != null) {
            try {
                click.run();
                return;
            } catch (SecurityException | IllegalArgumentException ignored) {
                // A vendor can reject an effect even when it reports hardware support.
                clicks[current.ordinal()] = null;
            }
        }
        key.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_PRESS);
    }
}
