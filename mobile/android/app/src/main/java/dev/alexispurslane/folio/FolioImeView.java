package dev.alexispurslane.folio;

import android.content.Context;
import android.graphics.Matrix;
import android.os.Build;
import android.os.SystemClock;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.text.SpannableStringBuilder;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.CursorAnchorInfo;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.ExtractedText;
import android.view.inputmethod.ExtractedTextRequest;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;

import org.json.JSONException;
import org.json.JSONObject;

/**
 * Transparent focusable {@link View} attached to {@link MainActivity} that exposes a full Android
 * {@link InputConnection} for Folio's Rust {@code DocumentWidget} (surrounding-text autocorrect,
 * swipe-to-type, predictive bar, voice dictation, CJK composition) and standard Iced
 * {@code TextInput} fields (direct preedit/commit mode).
 *
 * <p>{@link #onTouchEvent(MotionEvent)} always returns {@code false} so {@code NativeActivity}'s
 * {@code AInputQueue} receives all touch gestures directly.
 */
final class FolioImeView extends View {
    private static final int PURPOSE_SECURE = 1;
    private static final int PURPOSE_TERMINAL = 2;

    interface ImeBridge {
        void onSurroundingReplace(int deleteBeforeChars, int deleteAfterChars, String text);
        void onSurroundingMergePrev();
        void onSurroundingInsertParagraphBreak();
        void onImePreedit(String text, int cursorStartUtf8, int cursorEndUtf8);
        void onImeCommit(String text);
        void onUndo();
        void onRedo();
        String getSurroundingSnapshotJson();
        void writeClipboard(String text);
        String readClipboardOnUiThread();
    }

    private static final class PendingSurrounding {
        final boolean active;
        final String text;
        final int cursorUtf16;
        final int anchorUtf16;
        final boolean hasPrevBlock;

        PendingSurrounding(
                boolean active,
                String text,
                int cursorUtf16,
                int anchorUtf16,
                boolean hasPrevBlock) {
            this.active = active;
            this.text = text;
            this.cursorUtf16 = cursorUtf16;
            this.anchorUtf16 = anchorUtf16;
            this.hasPrevBlock = hasPrevBlock;
        }
    }

    private final ImeBridge bridge;
    private final SpannableStringBuilder editable = new SpannableStringBuilder();
    private final SurroundingDiff.MutationSink mutationSink;

    private boolean imeEnabled = false;
    private int imePurpose = 0;
    private float caretX = 0f;
    private float caretY = 0f;
    private float caretW = 2f;
    private float caretH = 20f;
    private boolean pendingShowIme = false;
    private boolean hostImeVisible = false;
    private boolean cursorUpdatesMonitor = false;

    private boolean surroundingActive = false;
    private boolean hasSyncedSurrounding = false;
    private String syncedText = "";
    private int syncedSelStart = 0;
    private int syncedSelEnd = 0;
    private boolean syncedHasLeadingSentinel = false;

    private String sentPreedit = "";
    private int sentPreeditSelStartUtf8 = 0;
    private int sentPreeditSelEndUtf8 = 0;

    private int batchDepth = 0;
    private boolean sawSetComposingTextInBatch = false;
    private PendingSurrounding deferredSurrounding = null;

    private int lastReportedSelStart = -1;
    private int lastReportedSelEnd = -1;
    private int lastReportedCompStart = -1;
    private int lastReportedCompEnd = -1;

    FolioImeView(Context context, ImeBridge bridge) {
        super(context);
        this.bridge = bridge;
        this.mutationSink = new SurroundingDiff.MutationSink() {
            @Override
            public void onReplace(int deleteBeforeChars, int deleteAfterChars, String text) {
                bridge.onSurroundingReplace(deleteBeforeChars, deleteAfterChars, text);
            }

            @Override
            public void onMergePrev() {
                bridge.onSurroundingMergePrev();
            }

            @Override
            public void onInsertParagraphBreak() {
                bridge.onSurroundingInsertParagraphBreak();
            }
        };
        setFocusable(true);
        setFocusableInTouchMode(true);
        setWillNotDraw(true);
        Selection.setSelection(editable, 0, 0);
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return imeEnabled;
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        return false;
    }

    @Override
    public void onWindowFocusChanged(boolean hasWindowFocus) {
        super.onWindowFocusChanged(hasWindowFocus);
        if (hasWindowFocus && pendingShowIme && imeEnabled) {
            pendingShowIme = false;
            showSoftInputNow();
        }
    }

    void setHostImeVisible(boolean visible) {
        this.hostImeVisible = visible;
    }

    void requestShowKeyboard() {
        pendingShowIme = true;
        if (!imeEnabled) {
            return;
        }
        if (!hasFocus()) {
            requestFocus();
        }
        if (hasWindowFocus()) {
            pendingShowIme = false;
            if (!hostImeVisible) {
                showSoftInputNow();
            }
        }
    }

    void applyImeState(boolean enabled, int purpose, float x, float y, float w, float h) {
        boolean wasEnabled = this.imeEnabled;
        int prevPurpose = this.imePurpose;
        this.imeEnabled = enabled;
        this.imePurpose = purpose;
        this.caretX = Math.max(0f, x);
        this.caretY = Math.max(0f, y);
        this.caretW = Math.max(2f, w);
        this.caretH = Math.max(16f, h);

        float density = Math.max(getResources().getDisplayMetrics().density, 1.0f);
        setTranslationX(this.caretX * density);
        setTranslationY(this.caretY * density);
        if (cursorUpdatesMonitor && enabled) {
            reportCursorAnchorInfo();
        }

        InputMethodManager imm = getImm();
        if (enabled) {
            if (pendingShowIme) {
                if (!hasFocus()) {
                    requestFocus();
                }
                if (hasWindowFocus()) {
                    pendingShowIme = false;
                    if (!hostImeVisible) {
                        showSoftInputNow();
                    }
                }
            } else if (purpose != prevPurpose && hasFocus() && imm != null) {
                imm.restartInput(this);
            }
        } else {
            pendingShowIme = false;
            clearSentPreeditIfNeeded();
            if ((wasEnabled || hostImeVisible) && imm != null) {
                imm.hideSoftInputFromWindow(getWindowToken(), 0);
            }
            if (hasFocus()) {
                clearFocus();
            }
        }
    }

    void applySurroundingState(
            boolean active,
            String text,
            int cursorUtf16,
            int anchorUtf16,
            boolean hasPrevBlock) {
        if (batchDepth > 0) {
            deferredSurrounding = new PendingSurrounding(
                    active, text, cursorUtf16, anchorUtf16, hasPrevBlock);
            return;
        }
        hasSyncedSurrounding = true;
        boolean wasActive = this.surroundingActive;
        InputMethodManager imm = getImm();

        if (!active) {
            this.surroundingActive = false;
            this.syncedText = "";
            this.syncedSelStart = 0;
            this.syncedSelEnd = 0;
            this.syncedHasLeadingSentinel = false;
            clearSentPreeditIfNeeded();
            BaseInputConnection.removeComposingSpans(editable);
            editable.clear();
            Selection.setSelection(editable, 0, 0);
            resetReportedSelection();
            if (wasActive && imeEnabled && imm != null) {
                imm.restartInput(this);
            }
            return;
        }

        String safeText = text != null ? text : "";
        String full = hasPrevBlock ? ("\n" + safeText) : safeText;
        int prefix = hasPrevBlock ? 1 : 0;
        int rawAnchor = Math.max(0, Math.min(anchorUtf16 + prefix, full.length()));
        int rawCursor = Math.max(0, Math.min(cursorUtf16 + prefix, full.length()));
        int selLo = SurroundingDiff.snapToCodePointBoundary(full, Math.min(rawAnchor, rawCursor));
        int selHi = SurroundingDiff.snapToCodePointBoundary(full, Math.max(rawAnchor, rawCursor));

        // Optimistic match: if Rust's committed buffer matches our local mirror, keep Gboard's
        // live composing span, shift state, and word-learning session untouched.
        if (wasActive
                && hasPrevBlock == syncedHasLeadingSentinel
                && full.equals(syncedText)
                && selLo == syncedSelStart
                && selHi == syncedSelEnd) {
            return;
        }

        // Same block text, selection-only update (e.g. tap or arrow key inside same paragraph).
        if (wasActive
                && hasPrevBlock == syncedHasLeadingSentinel
                && full.equals(syncedText)) {
            if (!sentPreedit.isEmpty()) {
                clearSentPreeditIfNeeded();
                BaseInputConnection.removeComposingSpans(editable);
                editable.replace(0, editable.length(), full);
            }
            syncedSelStart = selLo;
            syncedSelEnd = selHi;
            Selection.setSelection(editable, selLo, selHi);
            reportSelectionToImm();
            return;
        }

        // Block switch, undo/redo, merge/split, or entering surrounding mode from a TextInput.
        clearSentPreeditIfNeeded();
        this.surroundingActive = true;
        this.syncedText = full;
        this.syncedSelStart = selLo;
        this.syncedSelEnd = selHi;
        this.syncedHasLeadingSentinel = hasPrevBlock;

        BaseInputConnection.removeComposingSpans(editable);
        editable.replace(0, editable.length(), full);
        Selection.setSelection(editable, selLo, selHi);
        resetReportedSelection();

        if (imm != null && imeEnabled) {
            imm.restartInput(this);
            reportSelectionToImm();
        }
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
        if (!imeEnabled) {
            return null;
        }
        if (!hasSyncedSurrounding) {
            seedSurroundingFromNativeSnapshot();
        }
        configureEditorInfo(outAttrs);
        return new FolioInputConnection(this);
    }

    private void seedSurroundingFromNativeSnapshot() {
        String json = bridge.getSurroundingSnapshotJson();
        if (json == null || json.isEmpty()) {
            return;
        }
        try {
            JSONObject obj = new JSONObject(json);
            boolean active = obj.optBoolean("active", false);
            String text = obj.optString("text", "");
            int cursor = obj.optInt("cursorUtf16", 0);
            int anchor = obj.optInt("anchorUtf16", 0);
            boolean hasPrev = obj.optBoolean("hasPrevBlock", false);
            applySurroundingState(active, text, cursor, anchor, hasPrev);
        } catch (JSONException ignored) {
        }
    }

    private void configureEditorInfo(EditorInfo outAttrs) {
        if (surroundingActive) {
            if (imePurpose == PURPOSE_SECURE) {
                outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_VARIATION_PASSWORD
                        | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            } else if (imePurpose == PURPOSE_TERMINAL) {
                outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                        | InputType.TYPE_TEXT_FLAG_MULTI_LINE;
            } else {
                outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
                        | InputType.TYPE_TEXT_FLAG_AUTO_CORRECT
                        | InputType.TYPE_TEXT_FLAG_MULTI_LINE;
            }
            outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN
                    | EditorInfo.IME_ACTION_NONE;
            int selStart = Math.max(0, Selection.getSelectionStart(editable));
            int selEnd = Math.max(0, Selection.getSelectionEnd(editable));
            outAttrs.initialSelStart = Math.min(selStart, selEnd);
            outAttrs.initialSelEnd = Math.max(selStart, selEnd);
            if (Build.VERSION.SDK_INT >= 30) {
                outAttrs.setInitialSurroundingText(editable);
            }
        } else {
            if (imePurpose == PURPOSE_SECURE) {
                outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_VARIATION_PASSWORD
                        | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            } else {
                outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            }
            outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN
                    | EditorInfo.IME_ACTION_DONE;
            outAttrs.initialSelStart = 0;
            outAttrs.initialSelEnd = 0;
        }
    }

    private InputMethodManager getImm() {
        return (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
    }

    private void showSoftInputNow() {
        InputMethodManager imm = getImm();
        if (imm != null) {
            imm.showSoftInput(this, 0);
        }
    }

    private void clearSentPreeditIfNeeded() {
        if (!sentPreedit.isEmpty()) {
            sentPreedit = "";
            sentPreeditSelStartUtf8 = 0;
            sentPreeditSelEndUtf8 = 0;
            bridge.onImePreedit("", 0, 0);
        }
    }

    private void triggerHostUndoRedo(boolean isRedo) {
        boolean hadSentPreedit = !sentPreedit.isEmpty();
        clearSentPreeditIfNeeded();
        BaseInputConnection.removeComposingSpans(editable);
        if (hadSentPreedit && surroundingActive) {
            editable.replace(0, editable.length(), syncedText);
            int selLo = Math.max(0, Math.min(syncedSelStart, syncedText.length()));
            int selHi = Math.max(0, Math.min(syncedSelEnd, syncedText.length()));
            Selection.setSelection(editable, selLo, selHi);
        }
        reportSelectionToImm();
        if (isRedo) {
            bridge.onRedo();
        } else {
            bridge.onUndo();
        }
    }

    private void resetReportedSelection() {
        lastReportedSelStart = -1;
        lastReportedSelEnd = -1;
        lastReportedCompStart = -1;
        lastReportedCompEnd = -1;
    }

    private void reportSelectionToImm() {
        InputMethodManager imm = getImm();
        if (imm == null || !surroundingActive) {
            return;
        }
        int selStart = Math.max(0, Selection.getSelectionStart(editable));
        int selEnd = Math.max(0, Selection.getSelectionEnd(editable));
        int compStart = BaseInputConnection.getComposingSpanStart(editable);
        int compEnd = BaseInputConnection.getComposingSpanEnd(editable);
        if (selStart != lastReportedSelStart
                || selEnd != lastReportedSelEnd
                || compStart != lastReportedCompStart
                || compEnd != lastReportedCompEnd) {
            lastReportedSelStart = selStart;
            lastReportedSelEnd = selEnd;
            lastReportedCompStart = compStart;
            lastReportedCompEnd = compEnd;
            imm.updateSelection(this, selStart, selEnd, compStart, compEnd);
        }
    }

    private void reportCursorAnchorInfo() {
        InputMethodManager imm = getImm();
        if (imm == null) {
            return;
        }
        float density = Math.max(getResources().getDisplayMetrics().density, 1.0f);
        int[] loc = new int[2];
        getLocationOnScreen(loc);
        Matrix matrix = new Matrix();
        matrix.setTranslate(loc[0] - getTranslationX(), loc[1] - getTranslationY());
        float xPx = caretX * density;
        float topPx = caretY * density;
        float bottomPx = (caretY + caretH) * density;
        CursorAnchorInfo.Builder builder = new CursorAnchorInfo.Builder();
        builder.setMatrix(matrix);
        builder.setInsertionMarkerLocation(
                xPx, topPx, bottomPx, bottomPx, CursorAnchorInfo.FLAG_HAS_VISIBLE_REGION);
        if (surroundingActive) {
            int selStart = Math.max(0, Selection.getSelectionStart(editable));
            int selEnd = Math.max(0, Selection.getSelectionEnd(editable));
            builder.setSelectionRange(selStart, selEnd);
            int compStart = BaseInputConnection.getComposingSpanStart(editable);
            int compEnd = BaseInputConnection.getComposingSpanEnd(editable);
            if (compStart >= 0 && compEnd > compStart && compEnd <= editable.length()) {
                builder.setComposingText(compStart, editable.subSequence(compStart, compEnd));
            }
        }
        imm.updateCursorAnchorInfo(this, builder.build());
    }

    private void flushSurroundingChanges() {
        boolean hadComposingTextEdit = sawSetComposingTextInBatch;
        sawSetComposingTextInBatch = false;

        if (!surroundingActive) {
            drainDeferredSurrounding();
            return;
        }

        int rawCompStart = BaseInputConnection.getComposingSpanStart(editable);
        int rawCompEnd = BaseInputConnection.getComposingSpanEnd(editable);
        boolean hasComposingSpan = rawCompStart >= 0
                && rawCompEnd > rawCompStart
                && rawCompEnd <= editable.length();

        if (hasComposingSpan && (hadComposingTextEdit || !sentPreedit.isEmpty())) {
            int effStart = rawCompStart;
            if (syncedHasLeadingSentinel
                    && effStart == 0
                    && editable.length() > 0
                    && editable.charAt(0) == '\n') {
                effStart = 1;
            }
            if (effStart < rawCompEnd) {
                flushActivePreeditComposition(effStart, rawCompEnd);
                reportSelectionToImm();
                drainDeferredSurrounding();
                return;
            }
        }

        clearSentPreeditIfNeeded();
        String newFull = editable.toString();
        int rawSelStart = Math.max(0, Selection.getSelectionStart(editable));
        int rawSelEnd = Math.max(0, Selection.getSelectionEnd(editable));
        int newCursor = Math.min(newFull.length(), Math.max(rawSelStart, rawSelEnd));

        SurroundingDiff.Result diff = SurroundingDiff.compute(
                syncedText,
                syncedSelStart,
                syncedSelEnd,
                syncedHasLeadingSentinel,
                newFull,
                newCursor);

        if (!diff.isNoop()) {
            SurroundingDiff.emitMutations(diff, mutationSink);
            if (diff.mergePreviousBlock) {
                syncedHasLeadingSentinel = false;
                syncedText = newFull;
                syncedSelStart = Math.min(rawSelStart, rawSelEnd);
                syncedSelEnd = Math.max(rawSelStart, rawSelEnd);
            } else {
                syncedText = newFull;
                int rustCur = Math.max(0, Math.min(newFull.length(), diff.resultingRustCursorUtf16));
                syncedSelStart = rustCur;
                syncedSelEnd = rustCur;
            }
        }

        reportSelectionToImm();
        drainDeferredSurrounding();
    }

    private void flushActivePreeditComposition(int compStart, int compEnd) {
        String committedView = editable.subSequence(0, compStart).toString()
                + editable.subSequence(compEnd, editable.length()).toString();
        if (!committedView.equals(syncedText)) {
            SurroundingDiff.Result diff = SurroundingDiff.compute(
                    syncedText,
                    syncedSelStart,
                    syncedSelEnd,
                    syncedHasLeadingSentinel,
                    committedView,
                    compStart);
            if (!diff.isNoop()) {
                SurroundingDiff.emitMutations(diff, mutationSink);
                if (diff.mergePreviousBlock) {
                    syncedHasLeadingSentinel = false;
                }
                syncedText = committedView;
                int rustCur = Math.max(0, Math.min(committedView.length(), diff.resultingRustCursorUtf16));
                syncedSelStart = rustCur;
                syncedSelEnd = rustCur;
            }
        }

        String preedit = editable.subSequence(compStart, compEnd).toString();
        int selStart = Math.max(compStart, Math.min(compEnd, Selection.getSelectionStart(editable))) - compStart;
        int selEnd = Math.max(compStart, Math.min(compEnd, Selection.getSelectionEnd(editable))) - compStart;
        int u8Start = SurroundingDiff.utf16ToUtf8Offset(preedit, Math.min(selStart, selEnd));
        int u8End = SurroundingDiff.utf16ToUtf8Offset(preedit, Math.max(selStart, selEnd));
        if (!preedit.equals(sentPreedit)
                || u8Start != sentPreeditSelStartUtf8
                || u8End != sentPreeditSelEndUtf8) {
            sentPreedit = preedit;
            sentPreeditSelStartUtf8 = u8Start;
            sentPreeditSelEndUtf8 = u8End;
            bridge.onImePreedit(preedit, u8Start, u8End);
        }
    }

    private void drainDeferredSurrounding() {
        PendingSurrounding pending = deferredSurrounding;
        if (pending != null && batchDepth == 0) {
            deferredSurrounding = null;
            applySurroundingState(
                    pending.active,
                    pending.text,
                    pending.cursorUtf16,
                    pending.anchorUtf16,
                    pending.hasPrevBlock);
        }
    }

    private final class FolioInputConnection extends BaseInputConnection {
        FolioInputConnection(View targetView) {
            super(targetView, true);
        }

        @Override
        public Editable getEditable() {
            return editable;
        }

        @Override
        public boolean beginBatchEdit() {
            if (!surroundingActive) {
                return true;
            }
            batchDepth++;
            return super.beginBatchEdit();
        }

        @Override
        public boolean endBatchEdit() {
            if (!surroundingActive) {
                return false;
            }
            boolean result = super.endBatchEdit();
            if (batchDepth > 0) {
                batchDepth--;
            }
            if (batchDepth == 0) {
                flushSurroundingChanges();
            }
            return result;
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            if (!surroundingActive) {
                clearSentPreeditIfNeeded();
                String normalized = SurroundingDiff.normalizeLineEndings(
                        text != null ? text.toString() : "");
                if (normalized.indexOf('\n') >= 0) {
                    String[] parts = normalized.split("\n", -1);
                    for (int i = 0; i < parts.length; i++) {
                        if (!parts[i].isEmpty()) {
                            bridge.onImeCommit(parts[i]);
                        }
                        if (i + 1 < parts.length) {
                            dispatchSyntheticKey(KeyEvent.KEYCODE_ENTER);
                        }
                    }
                } else if (!normalized.isEmpty()) {
                    bridge.onImeCommit(normalized);
                }
                return true;
            }
            beginBatchEdit();
            try {
                return super.commitText(text, newCursorPosition);
            } finally {
                endBatchEdit();
            }
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            if (!surroundingActive) {
                String str = text != null ? text.toString() : "";
                int cursorUtf16 = newCursorPosition > 0 ? str.length() : 0;
                int u8 = SurroundingDiff.utf16ToUtf8Offset(str, cursorUtf16);
                sentPreedit = str;
                sentPreeditSelStartUtf8 = u8;
                sentPreeditSelEndUtf8 = u8;
                bridge.onImePreedit(str, u8, u8);
                return true;
            }
            beginBatchEdit();
            try {
                sawSetComposingTextInBatch = true;
                return super.setComposingText(text, newCursorPosition);
            } finally {
                endBatchEdit();
            }
        }

        @Override
        public boolean setComposingRegion(int start, int end) {
            if (!surroundingActive) {
                return true;
            }
            beginBatchEdit();
            try {
                return super.setComposingRegion(start, end);
            } finally {
                endBatchEdit();
            }
        }

        @Override
        public boolean finishComposingText() {
            if (!surroundingActive) {
                if (!sentPreedit.isEmpty()) {
                    String committed = sentPreedit;
                    clearSentPreeditIfNeeded();
                    bridge.onImeCommit(committed);
                }
                return true;
            }
            beginBatchEdit();
            try {
                return super.finishComposingText();
            } finally {
                endBatchEdit();
            }
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            if (!surroundingActive) {
                clearSentPreeditIfNeeded();
                for (int i = 0; i < beforeLength; i++) {
                    dispatchSyntheticKey(KeyEvent.KEYCODE_DEL);
                }
                for (int i = 0; i < afterLength; i++) {
                    dispatchSyntheticKey(KeyEvent.KEYCODE_FORWARD_DEL);
                }
                return true;
            }
            beginBatchEdit();
            try {
                return super.deleteSurroundingText(beforeLength, afterLength);
            } finally {
                endBatchEdit();
            }
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
            if (!surroundingActive) {
                return deleteSurroundingText(beforeLength, afterLength);
            }
            beginBatchEdit();
            try {
                return super.deleteSurroundingTextInCodePoints(beforeLength, afterLength);
            } finally {
                endBatchEdit();
            }
        }

        @Override
        public boolean setSelection(int start, int end) {
            if (!surroundingActive) {
                return true;
            }
            beginBatchEdit();
            try {
                return super.setSelection(start, end);
            } finally {
                endBatchEdit();
            }
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (event == null) {
                return false;
            }
            if (!surroundingActive) {
                return super.sendKeyEvent(event);
            }
            int keyCode = event.getKeyCode();
            int metaState = event.getMetaState();
            boolean ctrlOrMeta = (metaState & (KeyEvent.META_CTRL_MASK | KeyEvent.META_META_MASK)) != 0;
            boolean alt = (metaState & KeyEvent.META_ALT_MASK) != 0;
            boolean shift = (metaState & KeyEvent.META_SHIFT_MASK) != 0;
            int action = event.getAction();
            if (ctrlOrMeta && !alt && (action == KeyEvent.ACTION_DOWN || action == KeyEvent.ACTION_UP)) {
                if (keyCode == KeyEvent.KEYCODE_Z) {
                    if (action == KeyEvent.ACTION_DOWN) {
                        triggerHostUndoRedo(shift);
                    }
                    return true;
                }
                if (keyCode == KeyEvent.KEYCODE_Y && !shift) {
                    if (action == KeyEvent.ACTION_DOWN) {
                        triggerHostUndoRedo(true);
                    }
                    return true;
                }
            }
            boolean hasMods = ctrlOrMeta || alt || shift;
            if (!hasMods && (keyCode == KeyEvent.KEYCODE_DEL
                    || keyCode == KeyEvent.KEYCODE_FORWARD_DEL
                    || keyCode == KeyEvent.KEYCODE_ENTER
                    || keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER)) {
                if (action == KeyEvent.ACTION_DOWN) {
                    if (keyCode == KeyEvent.KEYCODE_DEL) {
                        handleSurroundingBackspaceKey();
                    } else if (keyCode == KeyEvent.KEYCODE_FORWARD_DEL) {
                        handleSurroundingForwardDeleteKey();
                    } else {
                        handleSurroundingEnterKey();
                    }
                }
                return true;
            }
            return super.sendKeyEvent(event);
        }

        private void handleSurroundingBackspaceKey() {
            beginBatchEdit();
            try {
                int selStart = Math.max(0, Selection.getSelectionStart(editable));
                int selEnd = Math.max(0, Selection.getSelectionEnd(editable));
                int lo = Math.min(selStart, selEnd);
                int hi = Math.max(selStart, selEnd);
                if (lo != hi) {
                    editable.delete(lo, hi);
                    Selection.setSelection(editable, lo, lo);
                } else {
                    int compStart = BaseInputConnection.getComposingSpanStart(editable);
                    int compEnd = BaseInputConnection.getComposingSpanEnd(editable);
                    if (compStart >= 0 && compEnd > compStart && lo > compStart && lo <= compEnd) {
                        sawSetComposingTextInBatch = true;
                    }
                    super.deleteSurroundingTextInCodePoints(1, 0);
                }
            } finally {
                endBatchEdit();
            }
        }

        private void handleSurroundingForwardDeleteKey() {
            beginBatchEdit();
            try {
                int selStart = Math.max(0, Selection.getSelectionStart(editable));
                int selEnd = Math.max(0, Selection.getSelectionEnd(editable));
                int lo = Math.min(selStart, selEnd);
                int hi = Math.max(selStart, selEnd);
                if (lo != hi) {
                    editable.delete(lo, hi);
                    Selection.setSelection(editable, lo, lo);
                } else {
                    super.deleteSurroundingTextInCodePoints(0, 1);
                }
            } finally {
                endBatchEdit();
            }
        }

        private void handleSurroundingEnterKey() {
            beginBatchEdit();
            try {
                int compStart = BaseInputConnection.getComposingSpanStart(editable);
                int compEnd = BaseInputConnection.getComposingSpanEnd(editable);
                if (compStart >= 0 && compEnd > compStart) {
                    super.finishComposingText();
                }
                super.commitText("\n", 1);
            } finally {
                endBatchEdit();
            }
        }

        @Override
        public boolean performEditorAction(int editorAction) {
            if (!surroundingActive) {
                dispatchSyntheticKey(KeyEvent.KEYCODE_ENTER);
                return true;
            }
            return super.performEditorAction(editorAction);
        }

        @Override
        public boolean performContextMenuAction(int id) {
            if (id == android.R.id.selectAll) {
                if (!surroundingActive) {
                    return false;
                }
                int start = syncedHasLeadingSentinel && editable.length() > 0 && editable.charAt(0) == '\n'
                        ? 1
                        : 0;
                return setSelection(start, editable.length());
            }
            if (id == android.R.id.copy || id == android.R.id.cut) {
                if (!surroundingActive) {
                    return false;
                }
                int minBound = syncedHasLeadingSentinel && editable.length() > 0 && editable.charAt(0) == '\n'
                        ? 1
                        : 0;
                int selStart = Math.max(minBound, Selection.getSelectionStart(editable));
                int selEnd = Math.max(minBound, Selection.getSelectionEnd(editable));
                int lo = Math.min(selStart, selEnd);
                int hi = Math.max(selStart, selEnd);
                if (hi > lo) {
                    bridge.writeClipboard(editable.subSequence(lo, hi).toString());
                    if (id == android.R.id.cut) {
                        commitText("", 1);
                    }
                }
                return true;
            }
            if (id == android.R.id.paste || id == android.R.id.pasteAsPlainText) {
                String clip = bridge.readClipboardOnUiThread();
                if (clip != null && !clip.isEmpty()) {
                    commitText(clip, 1);
                }
                return true;
            }
            if (id == android.R.id.undo || id == android.R.id.redo) {
                if (!surroundingActive) {
                    return false;
                }
                triggerHostUndoRedo(id == android.R.id.redo);
                return true;
            }
            return super.performContextMenuAction(id);
        }

        @Override
        public ExtractedText getExtractedText(ExtractedTextRequest request, int flags) {
            if (!surroundingActive) {
                return null;
            }
            ExtractedText out = new ExtractedText();
            out.text = editable.toString();
            out.startOffset = 0;
            out.selectionStart = Math.max(0, Selection.getSelectionStart(editable));
            out.selectionEnd = Math.max(0, Selection.getSelectionEnd(editable));
            out.flags = 0;
            return out;
        }

        @Override
        public boolean requestCursorUpdates(int cursorUpdateMode) {
            boolean immediate = (cursorUpdateMode & InputConnection.CURSOR_UPDATE_IMMEDIATE) != 0;
            cursorUpdatesMonitor = (cursorUpdateMode & InputConnection.CURSOR_UPDATE_MONITOR) != 0;
            if (immediate) {
                reportCursorAnchorInfo();
            }
            return true;
        }

        @Override
        public void closeConnection() {
            clearSentPreeditIfNeeded();
            super.closeConnection();
        }

        private void dispatchSyntheticKey(int keyCode) {
            long now = SystemClock.uptimeMillis();
            super.sendKeyEvent(new KeyEvent(now, now, KeyEvent.ACTION_DOWN, keyCode, 0));
            super.sendKeyEvent(new KeyEvent(now, now, KeyEvent.ACTION_UP, keyCode, 0));
        }
    }
}
