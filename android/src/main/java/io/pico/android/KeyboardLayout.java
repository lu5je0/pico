package io.pico.android;

/** Touch layout. Physical keyboards keep their normal OS mapping. */
final class KeyboardLayout {
    private KeyboardLayout() {}

    static final String SHORTCUTS = "/-[]=;:,";
    static final String SHIFTED = "$%<>+-&*";
    static final String DIGITS = "1234567890";
    // Columns share the same top and bottom. The left rail fits four
    // punctuation keys above ABC in the height of the three digit rows.
    static final String[][] NUMBER_COLUMNS = {
            {"@", "%", "-", "+", "Letters"},
            {"1", "4", "7", "Symbols"},
            {"2", "5", "8", "0"},
            {"3", "6", "9", "."},
            {"Backspace", "Space", "Language", "Enter"}
    };

    interface PadTarget {
        void place(int column, int row, float x, float y, float width, float height);
    }

    static void arrangeNumbers(float x, float y, float width, float pitch, float gap, PadTarget target) {
        float unit = (width - 4 * gap) / (2 * 65 + 3 * 77);
        for (int col = 0; col < NUMBER_COLUMNS.length; col++) {
            float w = (col == 0 || col == 4 ? 65 : 77) * unit;
            float top = y;
            for (int row = 0; row < NUMBER_COLUMNS[col].length; row++) {
                float height = col == 0 && row < 4 ? pitch * .75f : pitch;
                target.place(col, row, x, top, w, height);
                top += height;
            }
            x += w + gap;
        }
    }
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
