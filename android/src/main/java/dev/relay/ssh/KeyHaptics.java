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
        LIGHT("轻盈", 6, 140),
        CRISP("清脆", 7, 245),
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
    private MiKeyClick miClick;
    private final String[] descriptions = new String[Feel.values().length];

    KeyHaptics(Context context, SharedPreferences settings) {
        this.settings = settings;
        miClick = MiKeyClick.load(Build.MANUFACTURER, Build.BRAND);
        String saved = settings.getString(PREF, Feel.CRISP.name());
        for (Feel feel : Feel.values()) if (feel.name().equals(saved)) current = feel;
        if (Build.VERSION.SDK_INT >= 31) {
            VibratorManager manager = context.getSystemService(VibratorManager.class);
            if (manager != null && manager.getDefaultVibrator().hasVibrator()) {
                try {
                    configureManager(manager);
                    return;
                } catch (RuntimeException | LinkageError unsupported) {
                    // An incomplete HAL may throw during capability discovery.
                }
            }
        }
        Vibrator device = context.getSystemService(Vibrator.class);
        if (device == null || !device.hasVibrator()) return;
        for (Feel feel : Feel.values()) {
            VibrationEffect effect = fallback(device, feel);
            descriptions[feel.ordinal()] = "短震 · " + feel.duration + " ms";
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
            String path;
            // TICK is designed for rapid, repeated input. Avoid a long click
            // tail on every letter even if the device offers a CLICK primitive.
            if (feel != Feel.FIRM && shortTick && duration[1] <= 12) {
                effect = primitive(tick, feel == Feel.LIGHT ? .52f : .96f);
                path = "系统 Tick · " + duration[1] + " ms";
            } else if (shortClick && (feel == Feel.FIRM || duration[0] <= 12)) {
                float scale = feel == Feel.LIGHT ? .4f : feel == Feel.CRISP ? .77f : 1f;
                effect = primitive(click, scale);
                path = "系统 Click · " + duration[0] + " ms";
            } else {
                effect = fallback(device, feel);
                path = "短震 · " + feel.duration + " ms";
            }
            descriptions[feel.ordinal()] = path;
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

    String description() {
        if (current == Feel.CRISP && miClick != null) return "小米 MiHaptic · 瞬时轻击";
        int i = current.ordinal();
        return clicks[i] != null ? descriptions[i] : "系统键盘反馈";
    }

    void press(View key) {
        if (current == Feel.CRISP && miClick != null) {
            if (miClick.play()) return;
            miClick = null;
        }
        Runnable click = clicks[current.ordinal()];
        if (click != null) {
            try {
                click.run();
                return;
            } catch (RuntimeException | LinkageError ignored) {
                // A vendor can reject an effect even when it reports hardware support.
                clicks[current.ordinal()] = null;
            }
        }
        key.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_PRESS);
    }
}
