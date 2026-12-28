package io.pico.android;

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
        LIGHT("轻盈", 2, 145),
        CRISP("清脆", 3, 205),
        FIRM("扎实", 5, 235),
        NATIVE("原生", 4, 175);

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
            VibrationEffect effect = pulse(device, feel);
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
        for (Feel feel : Feel.values()) {
            VibrationEffect effect;
            String path;
            // A primitive's active time and braking tail vary by HAL. Keep
            // the three fixed strikes independent of the vendor's tuning.
            if (feel == Feel.NATIVE && duration[1] > 0 && duration[1] <= 12) {
                effect = primitive(tick, .73f);
                path = "系统 Tick · " + duration[1] + " ms";
            } else if (feel == Feel.NATIVE && duration[0] > 0 && duration[0] <= 12) {
                effect = primitive(click, .55f);
                path = "系统 Click · " + duration[0] + " ms";
            } else {
                effect = pulse(device, feel);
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

    private static VibrationEffect pulse(Vibrator device, Feel feel) {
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
        if (current == Feel.NATIVE && miClick != null) return "小米 MiHaptic · 瞬时轻击";
        int i = current.ordinal();
        return clicks[i] != null ? descriptions[i] : "系统键盘反馈";
    }

    void press(View key) {
        if (current == Feel.NATIVE && miClick != null) {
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
