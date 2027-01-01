package io.pico.android;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.util.SparseArray;
import android.view.MotionEvent;
import android.widget.FrameLayout;
import android.view.WindowInsets;
import android.os.Build;
import java.util.Locale;

/** Touch keyboard for the foreground terminal. The terminal retains input focus. */
public final class KeyboardView extends FrameLayout {
    public interface Listener {
        void key(String name, boolean ctrl, boolean alt, boolean shift);
        void ime(boolean enable);
        void systemIme();
        void choose(int index, String word);
    }

    private static final int CTRL = 1, ALT = 2, SHIFT = 4;
    private static final int REPEAT_DELAY_MS = 500, REPEAT_INTERVAL_MS = 30;
    private static final int MODIFIER_LOCK_MS = 470;
    private static final int GOLD = 0xfffcc73c, INK = 0xff252525, FG = 0xfff3e8d1;
    private static final int KEY = 0xff3b3a38, HINT = 0xffc9bda8;
    private static final String DIGITS = KeyboardLayout.DIGITS, PUNCT = "!@#$%^&*()";
    private final Listener listener;
    private final CandidatePanel candidates;
    private final KeyHaptics haptics;
    private final Typeface mono;
    private final float density;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.SUBPIXEL_TEXT_FLAG);
    private final Rect glyphBounds = new Rect();
    private final SparseArray<Press> fingers = new SparseArray<>();
    private int once, locked;
    private int bottomPad;
    static final int AUTO_GAP = -1, MAX_GAP_DP = 80;
    static final int DEFAULT_LIFT_DP = 2, MAX_LIFT_DP = 24;
    private int gapDp = AUTO_GAP;
    private int liftDp = DEFAULT_LIFT_DP;
    private float toolScale;
    private enum Page { LETTERS, NUMBERS, SYMBOLS }
    private Page page = Page.LETTERS;
    private boolean ime, composing;
    private Key[][] rows;

    KeyboardView(Ui context, KeyHaptics haptics, Listener listener) {
        super(context);
        this.listener = listener;
        this.haptics = haptics;
        setWillNotDraw(false);
        candidates = new CandidatePanel(context,haptics,listener);
        candidates.setVisibility(GONE);
        addView(candidates,new FrameLayout.LayoutParams(-1,-2));
        density = getResources().getDisplayMetrics().density;
        mono = Typeface.createFromAsset(context.getAssets(), "JetBrainsMonoNLNerdFontMono-Regular.ttf");
        paint.setTextAlign(Paint.Align.CENTER);
        paint.setStrokeJoin(Paint.Join.ROUND);
        paint.setStrokeCap(Paint.Cap.ROUND);
        setFocusable(false);
        setBackgroundColor(0xff1a1a19);
        buildRows();
    }

    public void setIme(boolean enable) {
        if (ime == enable) return;
        cancelPresses();
        ime = enable;
        composing = false;
        candidates.collapse();
        candidates.setVisibility(ime ? VISIBLE : GONE);
        if (ime) Ui.enter(candidates, 10, 150);
        page = Page.LETTERS;
        buildRows();
        requestLayout();
    }

    void candidates(String text,String[] words){
        composing = !text.isEmpty() || words.length != 0;
        candidates.update(text,words);
    }
    boolean collapseCandidates(){
        if(!candidates.expanded())return false;
        candidates.collapse();return true;
    }

    void setSpacing(int gap, int lift) {
        gap = Math.max(AUTO_GAP, Math.min(MAX_GAP_DP, gap));
        lift = Math.max(0, Math.min(MAX_LIFT_DP, lift));
        if (gapDp == gap && liftDp == lift) return;
        cancelPresses();
        gapDp = gap;
        liftDp = lift;
        requestLayout();
    }

    private float rowPitch() {
        float screen = getResources().getConfiguration().screenHeightDp;
        return screen < 520 ? Math.max(26, screen * .08f) : Math.max(41, Math.min(65, screen * 87 / 1280));
    }

    int autoGapDp() {
        if (getResources().getConfiguration().screenHeightDp < 520) return 0;
        WindowInsets wi = getRootWindowInsets();
        if (wi == null) return 0;
        int taken = Build.VERSION.SDK_INT >= 30
                ? wi.getInsets(WindowInsets.Type.navigationBars() | WindowInsets.Type.mandatorySystemGestures()
                        | WindowInsets.Type.displayCutout()).bottom
                : wi.getStableInsetBottom();
        return Math.max(0, Math.round(rowPitch() * 73 / 87 - taken / density));
    }

    private static final class Key {
        final String name, label, shifted, hint, shiftHint;
        final boolean literalShift, useMono;
        final RectF rect = new RectF(), hit = new RectF();
        final int mod;
        final boolean repeat;
        final Path icon;
        float weight = 1, size = 19;
        Press down;

        Key(String name) {
            this(name, name, "");
        }

        Key(String name, String label, String hint) {
            this(name, label, hint, null);
        }

        Key(String name, String label, String hint, String shiftedSymbol) {
            this.name = name;
            this.label = label;
            useMono = KeyboardLayout.useMono(label);
            this.hint = hint;
            mod = switch (name) { case "Ctrl" -> CTRL; case "Alt" -> ALT; case "Shift" -> SHIFT; default -> 0; };
            // Only text and individual terminal keys repeat. In particular, the
            // IME's Confirm action must never turn into repeated shell submits.
            repeat = name.length() == 1 || switch (name) {
                case "Backspace", "Space", "Enter", "Esc", "Tab",
                        "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "PageUp", "PageDown" -> true;
                default -> false;
            };
            literalShift = shiftedSymbol != null;
            shifted = literalShift ? shiftedSymbol : name.length() != 1 ? label :
                    DIGITS.contains(name) ? hint : label.toUpperCase(Locale.ROOT);
            this.shiftHint = !hint.isEmpty() && hint.equals(shifted) ? label : hint;
            icon = makeIcon(name);
        }

        Key style(float weight, float size) {
            this.weight = weight;
            this.size = size;
            return this;
        }

        String corner(boolean shift) {
            return shift ? shiftHint : hint;
        }
    }

    private static Key fn(String name, String label) {
        return new Key(name, label, "").style(1, 13);
    }

    private static Key[] chars(String letters, String hints, boolean ends) {
        Key[] keys = new Key[letters.length() + (ends ? 2 : 0)];
        if (ends) {
            keys[0] = fn("Shift", "").style(1.44f, 22);
            keys[keys.length - 1] = fn("Backspace", "").style(1.44f, 22);
        }
        for (int i = 0; i < letters.length(); i++) {
            String ch = letters.substring(i, i + 1);
            Key key = new Key(ch, ch.toUpperCase(Locale.ROOT), KeyboardLayout.hint(hints, i));
            key.size = 22;
            if (DIGITS.contains(ch)) key.style(1, 17);
            keys[i + (ends ? 1 : 0)] = key;
        }
        return keys;
    }

    private Key numberKey(String name) {
        return switch (name) {
            case "Letters" -> fn(name, "ABC").style(1, 17);
            case "Symbols" -> fn(name, "符号").style(1, 16);
            case "Language" -> fn(name, "");
            case "Enter" -> ime ? fn("Confirm", "回车").style(1, 17) : new Key(name).style(1, 24);
            case "Space", "Backspace" -> new Key(name).style(1, 23);
            default -> new Key(name).style(1, DIGITS.contains(name) || name.equals(".") ? 22 : 19);
        };
    }

    private void buildRows() {
        Key esc = fn("Esc","ESC");
        Key prefix = fn("Ctrl+B","^B").style(1,14);
        Key ctrl = fn("Ctrl","CTRL");
        Key alt = fn("Alt","ALT");
        Key left = fn("ArrowLeft", ""), right = fn("ArrowRight", "");
        Key[] shortcuts = new Key[1 + KeyboardLayout.SHORTCUTS.length()];
        shortcuts[0] = fn("Tab","TAB").style(1.12f,13);
        for (int i = 1; i < shortcuts.length; i++) {
            String normal = KeyboardLayout.shortcut(i-1, false);
            shortcuts[i] = new Key(normal, normal, "", KeyboardLayout.shortcut(i-1, true)).style(1,17);
        }
        Key[] controls = {esc, ctrl, prefix, alt, left, fn("ArrowDown",""), fn("ArrowUp",""), right};
        if (page == Page.NUMBERS) {
            rows = new Key[2 + KeyboardLayout.NUMBER_COLUMNS.length][];
            rows[0] = controls;
            rows[1] = shortcuts;
            for (int col = 0; col < KeyboardLayout.NUMBER_COLUMNS.length; col++) {
                String[] names = KeyboardLayout.NUMBER_COLUMNS[col];
                Key[] column = new Key[names.length];
                for (int j = 0; j < names.length; j++) column[j] = numberKey(names[j]);
                rows[2 + col] = column;
            }
        } else {
            rows = typingRows(controls, shortcuts, page == Page.SYMBOLS);
        }
        arrange(getWidth(), getHeight());
        invalidate();
    }

    private Key[][] typingRows(Key[] controls, Key[] shortcuts, boolean symbols) {
        Key[] bottomLetters=symbols?chars("'\"&(){}", "", true):chars("zxcvbnm", KeyboardLayout.LOWER_HINTS, true);
        if(ime&&!symbols)bottomLetters[0]=fn("Separator","'词").style(1.44f,16);
        String punctuation = KeyboardLayout.punctuation(ime, false);
        return new Key[][]{
                controls,
                shortcuts,
                symbols ? chars(DIGITS, PUNCT, false) : chars("qwertyuiop", DIGITS, false),
                symbols ? chars("~`_+$|\\<>?", "", false) : chars("asdfghjkl", KeyboardLayout.HOME_HINTS, false),
                bottomLetters,
                {fn(symbols ? "Letters" : "Numbers", symbols ? "ABC" : "123").style(108, 17),
                 new Key(punctuation, punctuation, KeyboardLayout.punctuation(ime, true), punctuation).style(57, 23),
                 new Key("Space").style(212, 23),
                 fn("Language", "").style(50, 14),
                 ime?fn("Confirm","回车").style(115,17):new Key("Enter").style(115, 24)}
        };
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        float pitch = rowPitch();
        // Keep the four typing rows anchored at the bottom and shrink only the two utility rows.
        toolScale = Math.min(1f, Math.max(.70f, 32f / pitch));
        int keys = Math.round((pitch * (4 + 2 * toolScale - 7f/87)) * density);
        // The key deck moves as a unit; its background fills the additional space.
        int pad = Math.round((gapDp == AUTO_GAP ? autoGapDp() : gapDp) * density)
                + Math.round(liftDp * density);
        int height = resolveSize(keys + pad, heightSpec);
        bottomPad = Math.max(0, height - keys);
        if(ime){
            int band=Math.round(2 * toolScale * (height-bottomPad) / (4 + 2 * toolScale - 7f/87));
            candidates.resize(band);
            candidates.getLayoutParams().height=candidates.expanded()?height-bottomPad:band;
        }
        super.onMeasure(widthSpec,MeasureSpec.makeMeasureSpec(height,MeasureSpec.EXACTLY));
    }

    @Override protected void onSizeChanged(int width, int height, int oldW, int oldH) {
        super.onSizeChanged(width, height, oldW, oldH);
        cancelPresses();
        arrange(width, height);
    }

    private void arrange(int width, int height) {
        if (width <= 0 || height <= 0) return;
        float dx = Math.min(7 * density, width * 8f / 589);
        float pitch = (height - bottomPad) / (4 + 2 * toolScale - 7f/87);
        float y = pitch * 8 / 87;
        float topHit = 0;
        float edge = Math.min(8 * density, width * 7f / 589);
        float halfKey = (width - edge * 2 + dx) / 20;
        int rowCount = page == Page.NUMBERS ? 2 : rows.length;
        for (int i = 0; i < rowCount; i++) {
            Key[] row = rows[i];
            float step = pitch * (i < 2 ? toolScale : 1);
            float dy = step * 15 / 87;
            float h = step - dy;
            float bottomHit = i == rows.length - 1 ? height - bottomPad : y + h + dy / 2;
            float margin = edge + (i == 3 && page == Page.LETTERS ? halfKey : 0);
            float endGap = i == 4 ? dx * .85f : 0;
            float weight = 0;
            for (Key k : row) weight += k.weight;
            float unit = (width - margin * 2 - (row.length - 1) * dx - 2 * endGap) / weight;
            float x = margin;
            for (int j = 0; j < row.length; j++) {
                Key k = row[j];
                float right = x + k.weight * unit;
                float before = dx + (j == 1 || j == row.length - 1 ? endGap : 0);
                float after = dx + (j == 0 || j == row.length - 2 ? endGap : 0);
                k.rect.set(x, y, right, y + h);
                k.hit.set(j == 0 ? 0 : x - before / 2, topHit,
                        j == row.length - 1 ? width : right + after / 2, bottomHit);
                x = right + after;
            }
            topHit = bottomHit;
            y += step;
        }
        if (page == Page.NUMBERS) {
            float firstHit = topHit;
            float dy = pitch * 15 / 87;
            KeyboardLayout.arrangeNumbers(edge, y, width - 2 * edge, pitch, dx,
                    (col, row, x, top, w, step) -> {
                        Key[] column = rows[col + 2];
                        Key k = column[row];
                        k.rect.set(x, top, x + w, top + step - dy);
                        k.hit.set(col == 0 ? 0 : x - dx / 2,
                                row == 0 ? firstHit : top - dy / 2,
                                col == KeyboardLayout.NUMBER_COLUMNS.length - 1 ? width : x + w + dx / 2,
                                row == column.length - 1 ? height - bottomPad : top + step - dy / 2);
                    });
        }
    }

    private static Path makeIcon(String name) {
        Path p = new Path();
        switch (name) {
            case "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown" -> {
                p.moveTo(4, 12); p.lineTo(20, 12);
                p.moveTo(13, 5); p.lineTo(20, 12); p.lineTo(13, 19);
            }
            case "Enter" -> {
                p.moveTo(20, 5); p.lineTo(20, 14); p.lineTo(4, 14);
                p.moveTo(10, 8); p.lineTo(4, 14); p.lineTo(10, 20);
            }
            case "Space" -> { p.moveTo(3, 9); p.lineTo(3, 15); p.lineTo(21, 15); p.lineTo(21, 9); }
            case "Shift" -> {
                p.moveTo(2, 13); p.lineTo(12, 3); p.lineTo(22, 13);
                p.lineTo(16, 13); p.lineTo(16, 20); p.lineTo(8, 20); p.lineTo(8, 13); p.close();
            }
            case "Backspace" -> {
                p.moveTo(9, 5); p.lineTo(22, 5); p.lineTo(22, 19); p.lineTo(9, 19); p.lineTo(2, 12); p.close();
                p.moveTo(11, 9); p.lineTo(17, 15); p.moveTo(11, 15); p.lineTo(17, 9);
            }
            default -> { return null; }
        }
        return p;
    }

    @Override protected void onDraw(Canvas canvas) {
        int mods = modifiers();
        for (int row=ime?2:0;row<rows.length;row++) {
            for (Key key : rows[row]) drawKey(canvas, key, mods);
        }
    }

    private void drawLanguage(Canvas canvas, RectF r, int color) {
        float scale = Math.min(r.width() * .76f, r.height() * .64f) / 36f;
        canvas.save();
        canvas.translate(r.centerX(), r.centerY());
        canvas.scale(scale, scale);
        paint.setTypeface(Typeface.DEFAULT);
        paint.setColor(color);
        paint.setAlpha(116);
        paint.setStyle(Paint.Style.STROKE);
        paint.setStrokeWidth(1.65f);
        canvas.drawArc(1, -13, 13, -1, 270, 90, false, paint);
        canvas.drawArc(-13, 1, -1, 13, 90, 90, false, paint);
        paint.setStyle(Paint.Style.FILL);
        paint.setTextSize(16);
        canvas.drawText(ime ? "英" : "中", ime ? 9 : -9, ime ? 13 : -2, paint);
        paint.setColor(color);
        paint.setTypeface(Typeface.DEFAULT_BOLD);
        paint.setTextSize(19);
        canvas.drawText(ime ? "中" : "英", ime ? -9 : 9, ime ? -1 : 14, paint);
        canvas.restore();
    }

    private void drawKeyLabel(Canvas canvas, String text, float x, float y) {
        // Full-width punctuation occupies only the lower left of its em square.
        if (text.equals("，") || text.equals("。")) {
            paint.setTextAlign(Paint.Align.LEFT);
            paint.getTextBounds(text, 0, text.length(), glyphBounds);
            canvas.drawText(text, x - glyphBounds.exactCenterX(), y - glyphBounds.exactCenterY(), paint);
            paint.setTextAlign(Paint.Align.CENTER);
        } else {
            canvas.drawText(text, x, y - (paint.ascent() + paint.descent()) / 2, paint);
        }
    }

    private void drawKey(Canvas canvas, Key k, int mods) {
        RectF r = k.rect;
        float x = r.centerX(), y = r.centerY();
        boolean active = k.down != null || (mods & k.mod) != 0;
        boolean shift = (mods & SHIFT) != 0;
        boolean swipe = k.down != null && k.down.swiped;
        int color = active ? INK : FG;
        paint.setColor(active ? GOLD : KEY);
        canvas.drawRoundRect(r, 6 * density, 6 * density, paint);
        paint.setColor(color);
        if (k.name.equals("Language")) {
            drawLanguage(canvas, r, color);
        } else if (k.icon != null) {
            float scale = Math.min((k.name.startsWith("Arrow") ? 20 : k.size) * density,
                    Math.min(r.width(), r.height()) * .77f) / 24f;
            canvas.save();
            canvas.translate(x, y);
            switch (k.name) {
                case "ArrowLeft" -> canvas.rotate(180);
                case "ArrowDown" -> canvas.rotate(90);
                case "ArrowUp" -> canvas.rotate(-90);
            }
            canvas.scale(scale, scale);
            canvas.translate(-12, -12);
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(1.8f);
            canvas.drawPath(k.icon, paint);
            paint.setStyle(Paint.Style.FILL);
            canvas.restore();
        } else {
            paint.setTypeface(k.useMono ? mono : Typeface.DEFAULT);
            String label = swipe ? k.down.alt : shift ? k.shifted : k.label;
            float size = Math.min((swipe ? 23 : k.size) * density, r.height() * .6f);
            paint.setTextSize(size);
            float textWidth = paint.measureText(label);
            float available = Math.max(1, r.width() - 4 * density);
            if (textWidth > available) paint.setTextSize(size * available / textWidth);
            boolean showHint = !swipe && !k.corner(shift).isEmpty();
            boolean punctuation = label.equals("，");
            float offset = showHint ? r.height() * (punctuation ? .16f : .085f) : 0;
            drawKeyLabel(canvas, label, x, y + offset);
            if (showHint) {
                paint.setColor(active ? INK : HINT);
                paint.setTextSize(Math.min(11 * density, r.height() * .27f));
                drawKeyLabel(canvas, k.corner(shift), x, r.top + r.height() * (punctuation ? .26f : .16f));
            }
        }
        if ((k.mod & locked) != 0) {
            float b = r.bottom - 3 * density;
            canvas.drawRoundRect(x - 7 * density, b - density * 2, x + 7 * density, b, density, density, paint);
        }
    }

    private int modifiers() {
        int mask = once | locked;
        for (int i = 0; i < fingers.size(); i++) mask |= fingers.valueAt(i).key.mod;
        return mask;
    }

    private final class Press implements Runnable {
        final Key key;
        final float x, y;
        final int mods;
        final String alt;
        final boolean repeat;
        boolean swiped, used, sent, outside, sliding;

        Press(Key key, float x, float y) {
            this.key = key;
            this.x = x;
            this.y = y;
            mods = modifiers();
            alt = key.corner((mods & SHIFT) != 0);
            repeat = key.repeat && (mods & (CTRL | ALT)) == 0
                    && !(ime && composing && key.name.equals("Space"));
        }

        @Override public void run() {
            if (key.down != this || outside || sliding || swiped) return;
            if (!hasWindowFocus() || !isShown() || candidates.expanded()) {
                cancelPresses();
                return;
            }
            if (key.name.equals("Language")) {
                sent = true;
                cancelPresses();
                listener.systemIme();
            } else if (key.mod != 0) {
                used = true;
                once &= ~key.mod;
                locked ^= key.mod;
                invalidate();
            } else if (repeat) {
                send();
                // Schedule from the actual dispatch. A busy UI thread must not
                // send a backlog of repeats when it becomes responsive again.
                if (key.down == this) postDelayed(this, REPEAT_INTERVAL_MS);
            }
        }

        void move(float newX, float newY) {
            outside = !key.hit.contains(newX, newY);
            if (outside) removeCallbacks(this);
            if (alt.isEmpty()) return;
            float dy = y - newY;
            // Require a deliberate upward gesture. Pulling back before release cancels it.
            float threshold = Math.max(20 * density, key.rect.height() * .56f);
            // Stop auto-repeat on exit, but keep the original key for a short tap.
            if (outside && KeyboardLayout.tapDrift(x-newX, dy, key.hit.width(), threshold))
                outside = false;
            sliding = dy >= threshold * .5f && dy >= Math.abs(x - newX);
            if (sliding) removeCallbacks(this);
            // Once the base character has fired, a later slide only stops it.
            boolean up = !sent && dy >= threshold * (swiped ? .8f : 1f) && dy >= Math.abs(x - newX) * 1.25f;
            if (swiped != up) {
                swiped = up;
                invalidate();
            }
        }

        boolean readyToSend() {
            return !sent && (!outside || swiped);
        }

        void send() {
            sent = true;
            if (key.name.equals("Ctrl+B")) listener.key("Ctrl+B", false, false, false);
            // Send the displayed shortcut literally, without a second US Shift mapping.
            else if (key.literalShift && (mods & SHIFT) != 0)
                listener.key(key.shifted, (mods & CTRL) != 0, (mods & ALT) != 0, false);
            else listener.key(swiped ? alt : key.name, (mods & CTRL) != 0, (mods & ALT) != 0,
                    !swiped && (mods & SHIFT) != 0);
        }

        void stop() {
            removeCallbacks(this);
            if (key.down == this) key.down = null;
        }
    }

    // A second finger can land before the first lifts, even on the same key.
    // Resolve pending taps in down order and repeat only the newest key.
    private void rollover(Key next) {
        if (next.name.equals("Numbers") || next.name.equals("Letters")
                || next.name.equals("Symbols") || next.name.equals("Language")) {
            cancelPresses();
            return;
        }
        for (int i = fingers.size() - 1; i >= 0; i--) {
            Press prior = fingers.valueAt(i);
            if (!prior.key.repeat) continue;
            removeCallbacks(prior);
            if (prior.key == next) {
                prior.stop();
                fingers.removeAt(i);
            }
            if (prior.readyToSend()) prior.send();
        }
    }

    private void press(int id, float x, float y) {
        for (int row=ime?2:0;row<rows.length;row++) {
            for (Key key : rows[row]) {
                if (!key.hit.contains(x, y)) continue;
                if (key.mod == 0) rollover(key);
                if (key.down != null) return;
                Press p = new Press(key, x, y);
                fingers.put(id, p);
                key.down = p;
                haptics.press(KeyboardView.this);
                if (key.mod != 0) {
                    postDelayed(p, MODIFIER_LOCK_MS);
                } else {
                    // Capture the chord before either finger lifts. A held modifier must not latch.
                    for (int i = 0; i < fingers.size(); i++) {
                        Press m = fingers.valueAt(i);
                        if (m.key.mod != 0) {
                            m.used = true;
                            removeCallbacks(m);
                        }
                    }
                    once = 0;
                    if (key.name.equals("Language")) postDelayed(p, android.view.ViewConfiguration.getLongPressTimeout());
                    else if (p.repeat) postDelayed(p, REPEAT_DELAY_MS);
                    // Swipe-capable keys wait for release or the first repeat.
                    if (key.repeat && p.alt.isEmpty()) p.send();
                }
                invalidate();
                return;
            }
        }
    }

    private void release(int id, float x, float y) {
        Press p = fingers.get(id);
        if (p == null) return;
        p.move(x, y);
        p.stop();
        fingers.remove(id);
        Key k = p.key;
        if (!p.readyToSend()) {
            invalidate();
            return;
        }
        if (k.mod != 0) {
            if (!p.used) {
                if ((locked & k.mod) != 0) locked &= ~k.mod;
                else once ^= k.mod;
            }
        } else {
            switch (k.name) {
                case "Language" -> listener.ime(!ime);
                case "Confirm" -> listener.key("Enter",false,false,false);
                case "Letters", "Numbers", "Symbols" -> {
                    cancelPresses();
                    page = switch (k.name) {
                        case "Numbers" -> Page.NUMBERS;
                        case "Symbols" -> Page.SYMBOLS;
                        default -> Page.LETTERS;
                    };
                    buildRows();
                }
                default -> p.send();
            }
        }
        invalidate();
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        int index = event.getActionIndex();
        if (event.getActionMasked() == MotionEvent.ACTION_DOWN && fingers.size() != 0) cancelPresses();
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN, MotionEvent.ACTION_MOVE -> {
                // A second finger can land before Android delivers a separate
                // move event for the first. Resolve it at its current position.
                boolean down = event.getActionMasked() != MotionEvent.ACTION_MOVE;
                for (int i = 0; i < event.getPointerCount(); i++) {
                    if (down && i == index) continue;
                    Press p = fingers.get(event.getPointerId(i));
                    if (p != null) p.move(event.getX(i), event.getY(i));
                }
                if (down) press(event.getPointerId(index), event.getX(index), event.getY(index));
            }
            case MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                int id = event.getPointerId(index);
                if (Build.VERSION.SDK_INT >= 33 && (event.getFlags() & MotionEvent.FLAG_CANCELED) != 0) {
                    Press p = fingers.get(id);
                    if (p != null) {
                        p.stop();
                        fingers.remove(id);
                        invalidate();
                    }
                } else release(id, event.getX(index), event.getY(index));
            }
            case MotionEvent.ACTION_CANCEL, MotionEvent.ACTION_OUTSIDE -> cancelPresses();
        }
        return true;
    }

    void cancelPresses() {
        for (int i = 0; i < fingers.size(); i++) fingers.valueAt(i).stop();
        fingers.clear();
        once = locked = 0;
        invalidate();
    }

    @Override public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (!hasFocus) cancelPresses();
    }

    @Override public void onVisibilityAggregated(boolean visible) {
        super.onVisibilityAggregated(visible);
        if (!visible) cancelPresses();
    }

    @Override public void onCancelPendingInputEvents() {
        cancelPresses();
        super.onCancelPendingInputEvents();
    }

    @Override protected void onDetachedFromWindow() {
        cancelPresses();
        super.onDetachedFromWindow();
    }
}
