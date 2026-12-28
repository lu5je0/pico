package io.pico.android;

/** English touch layout. Physical keyboards keep their normal OS mapping. */
final class KeyboardLayout {
    private KeyboardLayout() {}

    static final String SHORTCUTS = "/-[]=;:,";
    static final String SHIFTED = "$%<>+-&*";
    static final String DIGITS = "1234567890";
    static final String HOME_HINTS = "_\\{}()~'\"";
    static final String LOWER_HINTS = "@^#`?!|";
    static final String PERIOD = ".";

    static String hint(String hints, int index) {
        return hints.isEmpty() || hints.charAt(index) == ' ' ? "" : hints.substring(index, index + 1);
    }

    static String shortcut(int index, boolean shift) {
        return (shift ? SHIFTED : SHORTCUTS).substring(index, index + 1);
    }
}
