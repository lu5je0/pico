package io.pico.android;

/** Touch layout. Physical keyboards keep their normal OS mapping. */
final class KeyboardLayout {
    private KeyboardLayout() {}

    static final String SHORTCUTS = "/-[]=;:,";
    static final String SHIFTED = "$%<>+-&*";
    static final String DIGITS = "1234567890";
    static final String HOME_HINTS = "_\\{}()~'\"";
    static final String LOWER_HINTS = "@^#`?!|";

    // All ASCII keycaps share the English keyboard's font in either language.
    static boolean useMono(String label) {
        for (int i = 0; i < label.length(); i++) {
            if (label.charAt(i) > 127) return false;
        }
        return true;
    }

    static String punctuation(boolean chinese, boolean swipe) {
        if (chinese) return swipe ? "。" : "，";
        return swipe ? "" : ".";
    }

    // A short drift from the initial contact is still a tap, even across a
    // key boundary. A deliberate upward swipe is resolved separately.
    static boolean tapDrift(float dx, float dy, float keyWidth, float swipeThreshold) {
        return Math.abs(dx) <= keyWidth * .5f && Math.abs(dy) < swipeThreshold;
    }

    static String hint(String hints, int index) {
        return hints.isEmpty() || hints.charAt(index) == ' ' ? "" : hints.substring(index, index + 1);
    }

    static String shortcut(int index, boolean shift) {
        return (shift ? SHIFTED : SHORTCUTS).substring(index, index + 1);
    }
}
