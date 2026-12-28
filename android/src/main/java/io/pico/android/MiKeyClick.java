package io.pico.android;

import java.lang.reflect.Method;

/**
 * Optional Xiaomi MiHaptic transient. Only the two public SDK signatures
 * documented by Xiaomi are used. A phone without either provider needs no jar.
 */
final class MiKeyClick {
    private final Object player;
    private final Method start;

    private MiKeyClick(Object player, Method start) {
        this.player = player;
        this.start = start;
    }

    static MiKeyClick load(String manufacturer, String brand) {
        if (!xiaomi(manufacturer) && !xiaomi(brand)) return null;
        for (String prefix : new String[]{"miui.os.", "android.os."}) {
            try {
                Class<?> player = Class.forName(prefix + "HapticPlayer");
                if (!Boolean.TRUE.equals(player.getMethod("isAvailable").invoke(null))) continue;
                Class<?> effects = Class.forName(prefix + "DynamicEffect");
                Method transientClick = effects.getMethod("createTransient", float.class, float.class);
                Object effect = effects.getMethod("startCompose").invoke(null);
                Object pulse = transientClick.invoke(null, .78f, 1f);
                effects.getMethod("addPrimitive", float.class, transientClick.getReturnType())
                        .invoke(effect, 0f, pulse);
                return new MiKeyClick(player.getConstructor(effects).newInstance(effect),
                        player.getMethod("start"));
            } catch (ReflectiveOperationException | RuntimeException | LinkageError unsupported) {
                // Firmware may advertise a player with a different API.
            }
        }
        return null;
    }

    private static boolean xiaomi(String name) {
        return "Xiaomi".equalsIgnoreCase(name) || "Redmi".equalsIgnoreCase(name)
                || "POCO".equalsIgnoreCase(name);
    }

    boolean play() {
        try {
            start.invoke(player);
            return true;
        } catch (ReflectiveOperationException | RuntimeException | LinkageError unavailable) {
            return false;
        }
    }
}
