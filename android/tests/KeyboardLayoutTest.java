package io.pico.android;

import java.util.HashSet;
import java.util.Set;

public final class KeyboardLayoutTest {
    private static void check(boolean valid, String message) {
        if (!valid) throw new AssertionError(message);
    }

    private static Set<Character> layer(boolean shift) {
        String lower = KeyboardLayout.LOWER_HINTS;
        check(KeyboardLayout.hint(lower, 1).equals("^"), "X should swipe to ^ with or without Shift");
        check(KeyboardLayout.HOME_HINTS.length() == 9 && lower.length() == 7, "hint alignment");
        StringBuilder top = new StringBuilder();
        for (int i = 0; i < 8; i++) top.append(KeyboardLayout.shortcut(i, shift));
        check(top.toString().equals(shift ? "$%<>+-&*" : "/-[]=;:,"), "shortcut order");
        String keys = top.toString() + KeyboardLayout.punctuation(false, false) + KeyboardLayout.HOME_HINTS + lower;
        Set<Character> found = new HashSet<>();
        for (char key : keys.toCharArray()) {
            check(key != ' ' && found.add(key), "duplicate on one layer " + key);
        }
        return found;
    }

    private static void numberPad(float width, float pitch, float gap) {
        float[] ends = new float[5];
        float[] right = new float[5];
        String[] expected = {"123", "456", "789", "Symbols0."};
        StringBuilder[] rows = {new StringBuilder(), new StringBuilder(),
                new StringBuilder(), new StringBuilder()};
        KeyboardLayout.arrangeNumbers(0, 0, width, pitch, gap, (col, row, x, y, w, h) -> {
            check(Math.abs(y - ends[col]) < .001f && w > 0 && h > 0, "continuous column");
            check(Math.abs(x - (col == 0 ? 0 : right[col-1] + gap)) < .001f, "aligned columns");
            ends[col] = y + h;
            right[col] = x + w;
            String key = KeyboardLayout.NUMBER_COLUMNS[col][row];
            if (col > 0 && col < 4) rows[row].append(key);
            if (col != 0 || key.equals("Letters"))
                check(Math.abs(y - (col == 0 ? 3 : row) * pitch) < .001f, "aligned number rows");
        });
        for (int i = 0; i < rows.length; i++) check(rows[i].toString().equals(expected[i]), "digit row " + i);
        for (float bottom : ends) check(Math.abs(bottom - 4 * pitch) < .001f, "unchanged height");
        check(Math.abs(right[4] - width) < .001f, "exact keyboard width");
        check(String.join("", KeyboardLayout.NUMBER_COLUMNS[0]).equals("@%-+Letters"), "left keys");
        check(String.join("", KeyboardLayout.NUMBER_COLUMNS[4]).equals("BackspaceSpaceLanguageEnter"), "right keys");
    }

    public static void main(String[] args) {
        numberPad(380, 55, 5);
        numberPad(855.5f, 28.75f, 7);
        check(KeyboardLayout.DIGITS.equals("1234567890"), "Q to P");
        check(KeyboardLayout.tapDrift(20, 0, 107, 73), "finger crosses a side edge");
        check(KeyboardLayout.tapDrift(0, 43, 107, 73), "upward drift below swipe threshold");
        check(!KeyboardLayout.tapDrift(-80, 0, 107, 73), "dragging away still cancels");
        check(!KeyboardLayout.tapDrift(0, 73, 107, 73), "upward swipe is not a tap");
        for (char c = '!'; c <= '~'; c++) {
            check(KeyboardLayout.useMono(String.valueOf(c)), "ASCII key font " + c);
        }
        check(KeyboardLayout.useMono("123") && KeyboardLayout.useMono("ABC"), "layout switch font");
        for (String label : new String[]{"'词", "回车", "，", "。", "符号"}) {
            check(!KeyboardLayout.useMono(label), "Chinese key font " + label);
        }
        check(KeyboardLayout.punctuation(false, false).equals("."), "English tap");
        check(KeyboardLayout.punctuation(false, true).isEmpty(), "English has no swipe hint");
        check(KeyboardLayout.punctuation(true, false).equals("，"), "Chinese tap");
        check(KeyboardLayout.punctuation(true, true).equals("。"), "Chinese swipe");
        Set<Character> all = layer(false);
        all.addAll(layer(true));
        for (char c = '!'; c <= '~'; c++) {
            if (!Character.isLetterOrDigit(c)) check(all.remove(c), "missing " + c);
        }
        check(all.isEmpty(), "unexpected symbols");
        System.out.println("All 32 ASCII punctuation marks covered, no repeats within either layer");
    }
}
