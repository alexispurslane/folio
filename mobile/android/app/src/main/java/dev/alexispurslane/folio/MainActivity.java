package dev.alexispurslane.folio;

import android.app.Activity;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Color;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.view.Display;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.widget.FrameLayout;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.ref.WeakReference;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Native Android host activity for Folio.
 *
 * <p>Subclasses {@link NativeActivity} so {@code libfolio_ui.so} renders directly to the OS
 * hardware window surface via {@code winit}/{@code wgpu} (with OpenGL ES 3.0 and CPU fallback),
 * while attaching a transparent focusable {@link FolioImeView} for native Android IME editing,
 * bridging {@code WindowInsets}, Predictive Back, Storage Access Framework open/save,
 * {@code ACTION_VIEW} file imports, clipboard access, external URLs, and system bar appearance.
 */
public final class MainActivity extends NativeActivity {
    static {
        System.loadLibrary("folio_ui");
    }

    private static final int REQ_OPEN_FILE = 1001;
    private static final int REQ_SAVE_FILE = 1002;
    private static final long CLIPBOARD_READ_TIMEOUT_MS = 100L;

    // Status codes passed to nativeOnHostSaveResult.
    // Keep in sync with crates/folio-ui/src/android_shell.rs.
    private static final int HOST_SAVE_WRITTEN = 0;
    private static final int HOST_SAVE_FALLBACK_SAVE_AS = 1;
    private static final int HOST_SAVE_CANCELLED = 2;
    private static final int HOST_SAVE_FAILED = 3;

    private static final class PendingHostState {
        boolean hasTheme = false;
        String themeHex = "#FAF9F6";
        boolean themeDark = false;

        boolean backTarget = false;

        boolean hasIme = false;
        boolean imeEnabled = false;
        int imePurpose = 0;
        float imeX = 0f;
        float imeY = 0f;
        float imeW = 2f;
        float imeH = 20f;

        boolean hasSurrounding = false;
        boolean surActive = false;
        String surText = "";
        int surCursorUtf16 = 0;
        int surAnchorUtf16 = 0;
        boolean surHasPrevBlock = false;
    }

    private static final Object HOST_STATE_LOCK = new Object();
    private static final PendingHostState HOST_STATE = new PendingHostState();

    private static volatile WeakReference<MainActivity> currentActivity = new WeakReference<>(null);
    private static volatile String clipboardMirror = "";

    private FolioImeView imeView;
    private FolioOAuthSheetDialog activeOAuthDialog;
    private ClipboardManager clipboardManager;
    private ClipboardManager.OnPrimaryClipChangedListener clipChangedListener;
    private volatile boolean ignoreNextClipChanged = false;
    private boolean hasOwnClip = false;
    private long lastOwnClipTimestamp = -1L;
    private OnBackInvokedCallback backCallback;
    private boolean backCallbackRegistered = false;
    private long pendingOpenRequestId = 0L;
    private long pendingSaveDocId = 0L;
    private long pendingSaveDocVersion = 0L;
    private byte[] pendingSaveBytes = null;
    private boolean hasSentSystemAppearance = false;
    private boolean lastSentSystemDark = false;
    private boolean hasSentSafeInsets = false;
    private int lastSentTopPx = -1;
    private int lastSentRightPx = -1;
    private int lastSentBottomPx = -1;
    private int lastSentLeftPx = -1;
    private int lastSentImeBottomPx = -1;

    // -------------------------------------------------------------------------
    // Native JNI entry points implemented in crates/folio-ui/src/android_shell.rs
    // -------------------------------------------------------------------------

    private static native void nativeOnSafeInsets(
            float top, float right, float bottom, float left, float imeBottom);

    private static native void nativeOnClipboardMetaChanged(
            boolean hasText, boolean externalChanged);

    private static native void nativeOnSurroundingReplace(
            int deleteBeforeChars, int deleteAfterChars, String text);

    private static native void nativeOnSurroundingMergePrev();

    private static native void nativeOnSurroundingInsertParagraphBreak();

    private static native void nativeOnImePreedit(
            String text, int cursorStartUtf8, int cursorEndUtf8);

    private static native void nativeOnImeCommit(String text);

    private static native void nativeOnUndo();

    private static native void nativeOnRedo();

    private static native String nativeGetSurroundingSnapshotJson();

    private static native void nativeOnLifecycleSuspended();

    private static native boolean nativeOnBackPressed();

    private static native void nativeOnFilePicked(
            long requestId, String name, byte[] data, String uri);

    private static native void nativeOnExternalBytes(String name, byte[] data, String uri);

    private static native void nativeOnHostSaveResult(
            long docId,
            long docVersion,
            int statusCode,
            String uri,
            String displayName,
            String errorMsg);

    private static native void nativeOnOAuthCallbackUrl(String url);

    private static native void nativeOnOAuthAuthSheetCancelled();

    private static native void nativeOnSystemAppearanceChanged(boolean isDark);

    // -------------------------------------------------------------------------
    // Static JNI callbacks invoked by AndroidJniHost in crates/folio-ui/src/android_shell.rs
    // -------------------------------------------------------------------------

    public static void onRustImeState(
            boolean enabled, int purpose, float x, float y, float w, float h) {
        synchronized (HOST_STATE_LOCK) {
            HOST_STATE.hasIme = true;
            HOST_STATE.imeEnabled = enabled;
            HOST_STATE.imePurpose = purpose;
            HOST_STATE.imeX = x;
            HOST_STATE.imeY = y;
            HOST_STATE.imeW = w;
            HOST_STATE.imeH = h;
        }
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(activity::applyLatestImeOnUiThread);
        }
    }

    public static void onRustRequestShowIme() {
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(() -> {
                if (activity.imeView != null) {
                    activity.imeView.requestShowKeyboard();
                }
            });
        }
    }

    public static void onRustSurroundingChanged(
            boolean active, String text, int cursorUtf16, int anchorUtf16, boolean hasPrevBlock) {
        synchronized (HOST_STATE_LOCK) {
            HOST_STATE.hasSurrounding = true;
            HOST_STATE.surActive = active;
            HOST_STATE.surText = text != null ? text : "";
            HOST_STATE.surCursorUtf16 = cursorUtf16;
            HOST_STATE.surAnchorUtf16 = anchorUtf16;
            HOST_STATE.surHasPrevBlock = hasPrevBlock;
        }
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(activity::applyLatestSurroundingOnUiThread);
        }
    }

    public static void onRustClipboardWrite(String text) {
        String safeText = text != null ? text : "";
        clipboardMirror = safeText;
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(() -> activity.writeClipboardOnUiThread(safeText));
        }
    }

    public static String onRustClipboardRead() {
        MainActivity activity = currentActivity.get();
        if (activity == null) {
            String cached = clipboardMirror;
            return cached.isEmpty() ? null : cached;
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            String live = activity.refreshClipboardMirrorOnUiThread();
            return live.isEmpty() ? null : live;
        }
        if (!activity.isFinishing() && !activity.isDestroyed()) {
            CountDownLatch latch = new CountDownLatch(1);
            activity.runOnUiThread(() -> {
                try {
                    activity.refreshClipboardMirrorOnUiThread();
                } finally {
                    latch.countDown();
                }
            });
            try {
                latch.await(CLIPBOARD_READ_TIMEOUT_MS, TimeUnit.MILLISECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }
        String cached = clipboardMirror;
        return cached.isEmpty() ? null : cached;
    }

    public static void onRustOpenFilePicker(long requestId, String accept) {
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(() -> activity.openFilePickerOnUiThread(requestId, accept));
        }
    }

    public static void onRustSaveFileBytes(String suggestedName, String mimeType, byte[] data) {
        if (data == null) {
            return;
        }
        byte[] copy = data.clone();
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(
                    () -> activity.saveFileBytesForDocOnUiThread(
                            0L, 0L, suggestedName, mimeType, copy));
        }
    }

    public static void onRustSaveFileBytesForDoc(
            long docId, long docVersion, String suggestedName, String mimeType, byte[] data) {
        if (data == null) {
            if (docId != 0L) {
                nativeOnHostSaveResult(
                        docId, docVersion, HOST_SAVE_FAILED, null, null, "No document bytes to save");
            }
            return;
        }
        byte[] copy = data.clone();
        MainActivity activity = currentActivity.get();
        if (activity == null || activity.isFinishing() || activity.isDestroyed()) {
            if (docId != 0L) {
                nativeOnHostSaveResult(
                        docId, docVersion, HOST_SAVE_FAILED, null, null, "Activity unavailable");
            }
            return;
        }
        activity.runOnUiThread(
                () -> activity.saveFileBytesForDocOnUiThread(
                        docId, docVersion, suggestedName, mimeType, copy));
    }

    public static boolean onRustSaveToHostUri(
            long docId, long docVersion, String uriStr, byte[] data) {
        MainActivity activity = currentActivity.get();
        if (activity == null
                || activity.isFinishing()
                || activity.isDestroyed()
                || uriStr == null
                || uriStr.trim().isEmpty()
                || data == null) {
            return false;
        }
        byte[] copy = data.clone();
        activity.writeUriAsync(null, uriStr.trim(), copy, docId, docVersion, true);
        return true;
    }

    public static void onRustSetTheme(String hexBg, boolean isDark) {
        synchronized (HOST_STATE_LOCK) {
            HOST_STATE.hasTheme = true;
            HOST_STATE.themeHex = (hexBg != null && !hexBg.isEmpty()) ? hexBg : "#FAF9F6";
            HOST_STATE.themeDark = isDark;
        }
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(activity::applyLatestThemeOnUiThread);
        }
    }

    public static void onRustSetBackTarget(boolean hasTarget) {
        synchronized (HOST_STATE_LOCK) {
            HOST_STATE.backTarget = hasTarget;
        }
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(activity::applyLatestBackTargetOnUiThread);
        }
    }

    public static void onRustOpenUrl(String url) {
        if (url == null || url.isEmpty()) {
            return;
        }
        MainActivity activity = currentActivity.get();
        if (activity != null) {
            activity.runOnUiThread(() -> activity.openUrlOnUiThread(url));
        }
    }

    public static boolean onRustOpenOAuthAuthSheet(String authUrl, String redirectPrefix) {
        if (authUrl == null
                || authUrl.trim().isEmpty()
                || redirectPrefix == null
                || redirectPrefix.trim().isEmpty()) {
            return false;
        }
        MainActivity activity = currentActivity.get();
        if (activity == null || activity.isFinishing() || activity.isDestroyed()) {
            return false;
        }
        activity.runOnUiThread(() -> activity.openOAuthAuthSheetOnUiThread(authUrl, redirectPrefix));
        return true;
    }

    // -------------------------------------------------------------------------
    // Activity lifecycle
    // -------------------------------------------------------------------------

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        currentActivity = new WeakReference<>(this);
        reportSystemAppearance(getResources().getConfiguration());
        super.onCreate(savedInstanceState);

        configureEdgeToEdge();
        setupClipboardWatcher();
        attachImeView();
        installInsetsBridge();
        initPredictiveBackCallback();

        replayPendingHostStateOnUiThread();
        handleIncomingIntentIfPresent(getIntent());
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        super.surfaceCreated(holder);
        if (holder != null) {
            applyPreferredSurfaceFrameRate(holder.getSurface());
        }
    }

    private void applyPreferredSurfaceFrameRate(Surface surface) {
        if (surface == null || !surface.isValid() || Build.VERSION.SDK_INT < 30) {
            return;
        }
        try {
            Display display = getDisplay();
            if (display == null) {
                return;
            }
            Display.Mode active = display.getMode();
            float maxHz = active != null ? active.getRefreshRate() : 60.0f;
            for (Display.Mode mode : display.getSupportedModes()) {
                if (active == null
                        || (mode.getPhysicalWidth() == active.getPhysicalWidth()
                                && mode.getPhysicalHeight() == active.getPhysicalHeight())) {
                    if (mode.getRefreshRate() > maxHz) {
                        maxHz = mode.getRefreshRate();
                    }
                }
            }
            if (Build.VERSION.SDK_INT >= 31) {
                surface.setFrameRate(
                        maxHz,
                        Surface.FRAME_RATE_COMPATIBILITY_DEFAULT,
                        Surface.CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS);
            } else {
                surface.setFrameRate(maxHz, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
            }
        } catch (Throwable ignored) {
            // Best-effort smooth refresh hint; fall back to default display pacing.
        }
    }

    @Override
    protected void onPause() {
        nativeOnLifecycleSuspended();
        super.onPause();
    }

    @Override
    protected void onResume() {
        super.onResume();
        currentActivity = new WeakReference<>(this);
        reportSystemAppearance(getResources().getConfiguration());
        View decor = getWindow().getDecorView();
        if (decor != null) {
            decor.requestApplyInsets();
        }
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        reportSystemAppearance(newConfig);
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            notifyClipboardMetaOnUiThread(false);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleIncomingIntentIfPresent(intent);
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (!nativeOnBackPressed()) {
            super.onBackPressed();
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_OPEN_FILE) {
            long reqId = pendingOpenRequestId;
            pendingOpenRequestId = 0L;
            if (resultCode == Activity.RESULT_OK && data != null && data.getData() != null) {
                Uri uri = data.getData();
                tryTakePersistableReadWritePermission(uri, data);
                String uriStr = uri.toString();
                readUriAsync(uri, (name, bytes) -> nativeOnFilePicked(reqId, name, bytes, uriStr));
            }
        } else if (requestCode == REQ_SAVE_FILE) {
            long docId = pendingSaveDocId;
            long docVersion = pendingSaveDocVersion;
            byte[] bytes = pendingSaveBytes;
            pendingSaveDocId = 0L;
            pendingSaveDocVersion = 0L;
            pendingSaveBytes = null;
            if (resultCode != Activity.RESULT_OK || data == null || data.getData() == null) {
                if (docId != 0L) {
                    nativeOnHostSaveResult(
                            docId, docVersion, HOST_SAVE_CANCELLED, null, null, null);
                }
            } else if (bytes == null) {
                if (docId != 0L) {
                    nativeOnHostSaveResult(
                            docId,
                            docVersion,
                            HOST_SAVE_FAILED,
                            null,
                            null,
                            "Pending save payload missing");
                }
            } else {
                Uri uri = data.getData();
                tryTakePersistableReadWritePermission(uri, data);
                writeUriAsync(uri, uri.toString(), bytes, docId, docVersion, false);
            }
        }
    }

    @Override
    protected void onDestroy() {
        dismissActiveOAuthDialogWithoutCancel();
        if (Build.VERSION.SDK_INT >= 33 && backCallbackRegistered && backCallback != null) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
            backCallbackRegistered = false;
        }
        if (clipboardManager != null && clipChangedListener != null) {
            clipboardManager.removePrimaryClipChangedListener(clipChangedListener);
            clipChangedListener = null;
        }
        if (currentActivity.get() == this) {
            currentActivity = new WeakReference<>(null);
        }
        super.onDestroy();
    }

    // -------------------------------------------------------------------------
    // Window chrome, insets, predictive back, IME host setup
    // -------------------------------------------------------------------------

    @SuppressWarnings("deprecation")
    private void configureEdgeToEdge() {
        Window window = getWindow();
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false);
        } else {
            View decor = window.getDecorView();
            if (decor != null) {
                int flags = View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                        | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION;
                decor.setSystemUiVisibility(flags);
            }
        }
    }

    private void attachImeView() {
        imeView = new FolioImeView(this, new FolioImeView.ImeBridge() {
            @Override
            public void onSurroundingReplace(
                    int deleteBeforeChars, int deleteAfterChars, String text) {
                nativeOnSurroundingReplace(deleteBeforeChars, deleteAfterChars, text);
            }

            @Override
            public void onSurroundingMergePrev() {
                nativeOnSurroundingMergePrev();
            }

            @Override
            public void onSurroundingInsertParagraphBreak() {
                nativeOnSurroundingInsertParagraphBreak();
            }

            @Override
            public void onImePreedit(String text, int cursorStartUtf8, int cursorEndUtf8) {
                nativeOnImePreedit(text, cursorStartUtf8, cursorEndUtf8);
            }

            @Override
            public void onImeCommit(String text) {
                nativeOnImeCommit(text);
            }

            @Override
            public void onUndo() {
                nativeOnUndo();
            }

            @Override
            public void onRedo() {
                nativeOnRedo();
            }

            @Override
            public String getSurroundingSnapshotJson() {
                return nativeGetSurroundingSnapshotJson();
            }

            @Override
            public void writeClipboard(String text) {
                writeClipboardOnUiThread(text);
            }

            @Override
            public String readClipboardOnUiThread() {
                return refreshClipboardMirrorOnUiThread();
            }
        });
        FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(
                1, 1);
        addContentView(imeView, params);
    }

    private void installInsetsBridge() {
        View decor = getWindow().getDecorView();
        if (decor == null) {
            return;
        }
        decor.setOnApplyWindowInsetsListener((v, windowInsets) -> {
            float density = Math.max(getResources().getDisplayMetrics().density, 1.0f);
            int topPx;
            int rightPx;
            int bottomPx;
            int leftPx;
            int imeBottomPx;

            boolean imeVisible;
            if (Build.VERSION.SDK_INT >= 30) {
                Insets bars = windowInsets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                Insets ime = windowInsets.getInsets(WindowInsets.Type.ime());
                topPx = bars.top;
                rightPx = bars.right;
                bottomPx = bars.bottom;
                leftPx = bars.left;
                imeBottomPx = ime.bottom;
                imeVisible = windowInsets.isVisible(WindowInsets.Type.ime()) || imeBottomPx > 0;
            } else {
                @SuppressWarnings("deprecation")
                int t = windowInsets.getSystemWindowInsetTop();
                @SuppressWarnings("deprecation")
                int r = windowInsets.getSystemWindowInsetRight();
                @SuppressWarnings("deprecation")
                int b = windowInsets.getSystemWindowInsetBottom();
                @SuppressWarnings("deprecation")
                int l = windowInsets.getSystemWindowInsetLeft();
                @SuppressWarnings("deprecation")
                int stableB = windowInsets.getStableInsetBottom();
                topPx = t;
                rightPx = r;
                bottomPx = stableB;
                leftPx = l;
                imeBottomPx = (b > stableB) ? b : 0;
                imeVisible = imeBottomPx > 0;
            }

            if (imeView != null) {
                imeView.setHostImeVisible(imeVisible);
            }

            if (!hasSentSafeInsets
                    || topPx != lastSentTopPx
                    || rightPx != lastSentRightPx
                    || bottomPx != lastSentBottomPx
                    || leftPx != lastSentLeftPx
                    || imeBottomPx != lastSentImeBottomPx) {
                hasSentSafeInsets = true;
                lastSentTopPx = topPx;
                lastSentRightPx = rightPx;
                lastSentBottomPx = bottomPx;
                lastSentLeftPx = leftPx;
                lastSentImeBottomPx = imeBottomPx;
                nativeOnSafeInsets(
                        topPx / density,
                        rightPx / density,
                        bottomPx / density,
                        leftPx / density,
                        imeBottomPx / density);
            }
            return windowInsets;
        });
        decor.post(decor::requestApplyInsets);
    }

    private void initPredictiveBackCallback() {
        if (Build.VERSION.SDK_INT >= 33) {
            backCallback = () -> {
                if (!nativeOnBackPressed()) {
                    finish();
                }
            };
        }
    }

    private void replayPendingHostStateOnUiThread() {
        applyLatestThemeOnUiThread();
        applyLatestBackTargetOnUiThread();
        applyLatestSurroundingOnUiThread();
        applyLatestImeOnUiThread();
    }

    private void applyLatestThemeOnUiThread() {
        String hex;
        boolean isDark;
        synchronized (HOST_STATE_LOCK) {
            hex = HOST_STATE.hasTheme ? HOST_STATE.themeHex : "#FAF9F6";
            isDark = HOST_STATE.hasTheme && HOST_STATE.themeDark;
        }
        applyBarAppearance(hex, isDark);
    }

    private void applyLatestBackTargetOnUiThread() {
        boolean hasTarget;
        synchronized (HOST_STATE_LOCK) {
            hasTarget = HOST_STATE.backTarget;
        }
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            if (hasTarget && !backCallbackRegistered) {
                getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                        OnBackInvokedDispatcher.PRIORITY_DEFAULT, backCallback);
                backCallbackRegistered = true;
            } else if (!hasTarget && backCallbackRegistered) {
                getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
                backCallbackRegistered = false;
            }
        }
    }

    private void applyLatestSurroundingOnUiThread() {
        if (imeView == null) {
            return;
        }
        boolean hasSur;
        boolean active;
        String text;
        int cursor;
        int anchor;
        boolean hasPrev;
        synchronized (HOST_STATE_LOCK) {
            hasSur = HOST_STATE.hasSurrounding;
            active = HOST_STATE.surActive;
            text = HOST_STATE.surText;
            cursor = HOST_STATE.surCursorUtf16;
            anchor = HOST_STATE.surAnchorUtf16;
            hasPrev = HOST_STATE.surHasPrevBlock;
        }
        if (hasSur) {
            imeView.applySurroundingState(active, text, cursor, anchor, hasPrev);
        }
    }

    private void applyLatestImeOnUiThread() {
        if (imeView == null) {
            return;
        }
        boolean hasIme;
        boolean enabled;
        int purpose;
        float x;
        float y;
        float w;
        float h;
        synchronized (HOST_STATE_LOCK) {
            hasIme = HOST_STATE.hasIme;
            enabled = HOST_STATE.imeEnabled;
            purpose = HOST_STATE.imePurpose;
            x = HOST_STATE.imeX;
            y = HOST_STATE.imeY;
            w = HOST_STATE.imeW;
            h = HOST_STATE.imeH;
        }
        if (hasIme) {
            imeView.applyImeState(enabled, purpose, x, y, w, h);
        }
    }

    @SuppressWarnings("deprecation")
    private void applyBarAppearance(String hexColor, boolean isDark) {
        try {
            int color = Color.parseColor(hexColor);
            Window window = getWindow();
            View decor = window.getDecorView();
            if (decor != null) {
                decor.setBackgroundColor(color);
            }
            if (Build.VERSION.SDK_INT < 35) {
                window.setStatusBarColor(color);
                window.setNavigationBarColor(color);
            }
            if (Build.VERSION.SDK_INT >= 30) {
                WindowInsetsController ctl = decor != null ? decor.getWindowInsetsController() : null;
                if (ctl != null) {
                    int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                            | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                    ctl.setSystemBarsAppearance(isDark ? 0 : mask, mask);
                }
            } else if (decor != null) {
                int flags = decor.getSystemUiVisibility();
                int lightMask = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
                        | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
                if (isDark) {
                    flags &= ~lightMask;
                } else {
                    flags |= lightMask;
                }
                decor.setSystemUiVisibility(flags);
            }
        } catch (IllegalArgumentException ignored) {
        }
    }

    // -------------------------------------------------------------------------
    // Clipboard metadata watcher & explicit read/write bridge
    // -------------------------------------------------------------------------

    private void setupClipboardWatcher() {
        clipboardManager = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
        if (clipboardManager != null) {
            clipChangedListener = () -> notifyClipboardMetaOnUiThread(true);
            clipboardManager.addPrimaryClipChangedListener(clipChangedListener);
            notifyClipboardMetaOnUiThread(false);
        }
    }

    private void writeClipboardOnUiThread(String text) {
        String safeText = text != null ? text : "";
        clipboardMirror = safeText;
        if (clipboardManager != null) {
            ignoreNextClipChanged = true;
            clipboardManager.setPrimaryClip(ClipData.newPlainText("Folio", safeText));
            hasOwnClip = !safeText.isEmpty();
            if (Build.VERSION.SDK_INT >= 26) {
                ClipDescription desc = clipboardManager.getPrimaryClipDescription();
                lastOwnClipTimestamp = (desc != null) ? desc.getTimestamp() : -1L;
            }
        }
    }

    /**
     * Reports clipboard text presence and external-change status using only metadata APIs
     * ({@code hasPrimaryClip()} + {@code getPrimaryClipDescription()}) so Android 12+ never
     * shows spurious "Folio pasted from ..." toasts on focus or background clip changes.
     */
    private void notifyClipboardMetaOnUiThread(boolean fromClipChangedListener) {
        if (clipboardManager == null) {
            return;
        }
        try {
            boolean hasPrimary = clipboardManager.hasPrimaryClip();
            ClipDescription desc = hasPrimary ? clipboardManager.getPrimaryClipDescription() : null;
            boolean hasText = desc != null
                    && (desc.hasMimeType(ClipDescription.MIMETYPE_TEXT_PLAIN)
                            || desc.hasMimeType(ClipDescription.MIMETYPE_TEXT_HTML)
                            || desc.hasMimeType("text/*"));
            boolean externalChanged;
            if (!hasText) {
                hasOwnClip = false;
                lastOwnClipTimestamp = -1L;
                ignoreNextClipChanged = false;
                externalChanged = true;
            } else if (fromClipChangedListener && ignoreNextClipChanged) {
                ignoreNextClipChanged = false;
                if (Build.VERSION.SDK_INT >= 26) {
                    lastOwnClipTimestamp = desc.getTimestamp();
                }
                externalChanged = false;
            } else if (Build.VERSION.SDK_INT >= 26 && hasOwnClip && lastOwnClipTimestamp > 0L) {
                externalChanged = desc.getTimestamp() != lastOwnClipTimestamp;
                if (externalChanged) {
                    hasOwnClip = false;
                }
            } else {
                externalChanged = !hasOwnClip || fromClipChangedListener;
                if (externalChanged) {
                    hasOwnClip = false;
                }
            }
            nativeOnClipboardMetaChanged(hasText, externalChanged);
        } catch (SecurityException ignored) {
        }
    }

    private String refreshClipboardMirrorOnUiThread() {
        if (clipboardManager == null) {
            return clipboardMirror;
        }
        try {
            if (!clipboardManager.hasPrimaryClip()) {
                if (hasWindowFocus()) {
                    clipboardMirror = "";
                }
                return clipboardMirror;
            }
            ClipData clip = clipboardManager.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return clipboardMirror;
            }
            CharSequence seq = clip.getItemAt(0).coerceToText(this);
            String value = seq != null ? seq.toString() : "";
            clipboardMirror = value;
            return value;
        } catch (SecurityException ignored) {
            return clipboardMirror;
        }
    }

    // -------------------------------------------------------------------------
    // Storage Access Framework, ACTION_VIEW, and external URLs
    // -------------------------------------------------------------------------

    private void openFilePickerOnUiThread(long requestId, String accept) {
        pendingOpenRequestId = requestId;
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION
                        | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                        | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        intent.setType("*/*");
        try {
            startActivityForResult(intent, REQ_OPEN_FILE);
        } catch (ActivityNotFoundException ignored) {
            pendingOpenRequestId = 0L;
        }
    }

    private void saveFileBytesForDocOnUiThread(
            long docId, long docVersion, String suggestedName, String mimeType, byte[] data) {
        if (isFinishing() || isDestroyed()) {
            if (docId != 0L) {
                nativeOnHostSaveResult(
                        docId, docVersion, HOST_SAVE_FAILED, null, null, "Activity unavailable");
            }
            return;
        }
        pendingSaveDocId = docId;
        pendingSaveDocVersion = docVersion;
        pendingSaveBytes = data;
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION
                        | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                        | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        String cleanMime = (mimeType != null && mimeType.contains(";"))
                ? mimeType.substring(0, mimeType.indexOf(';')).trim()
                : (mimeType != null && !mimeType.isEmpty() ? mimeType : "text/markdown");
        intent.setType(cleanMime);
        intent.putExtra(
                Intent.EXTRA_TITLE,
                (suggestedName != null && !suggestedName.isEmpty()) ? suggestedName : "Untitled.md");
        try {
            startActivityForResult(intent, REQ_SAVE_FILE);
        } catch (ActivityNotFoundException e) {
            pendingSaveDocId = 0L;
            pendingSaveDocVersion = 0L;
            pendingSaveBytes = null;
            if (docId != 0L) {
                nativeOnHostSaveResult(
                        docId,
                        docVersion,
                        HOST_SAVE_FAILED,
                        null,
                        null,
                        errorMessageOrClass(e));
            }
        }
    }

    private static boolean isNightModeDark(Configuration config) {
        return config != null
                && (config.uiMode & Configuration.UI_MODE_NIGHT_MASK)
                        == Configuration.UI_MODE_NIGHT_YES;
    }

    private void reportSystemAppearance(Configuration config) {
        if (config == null) {
            return;
        }
        boolean isDark = isNightModeDark(config);
        if (!hasSentSystemAppearance || isDark != lastSentSystemDark) {
            hasSentSystemAppearance = true;
            lastSentSystemDark = isDark;
            nativeOnSystemAppearanceChanged(isDark);
        }
    }

    private void openOAuthAuthSheetOnUiThread(String authUrl, String redirectPrefix) {
        if (isFinishing() || isDestroyed()) {
            nativeOnOAuthAuthSheetCancelled();
            return;
        }
        dismissActiveOAuthDialogWithoutCancel();
        boolean isDark;
        synchronized (HOST_STATE_LOCK) {
            isDark = HOST_STATE.hasTheme
                    ? HOST_STATE.themeDark
                    : isNightModeDark(getResources().getConfiguration());
        }
        FolioOAuthSheetDialog dialog = new FolioOAuthSheetDialog(
                this,
                authUrl,
                redirectPrefix,
                isDark,
                MainActivity::nativeOnOAuthCallbackUrl,
                MainActivity::nativeOnOAuthAuthSheetCancelled);
        dialog.setOnDismissListener(d -> {
            if (activeOAuthDialog == dialog) {
                activeOAuthDialog = null;
            }
        });
        activeOAuthDialog = dialog;
        dialog.show();
    }

    private void dismissActiveOAuthDialogWithoutCancel() {
        FolioOAuthSheetDialog dialog = activeOAuthDialog;
        activeOAuthDialog = null;
        if (dialog != null) {
            dialog.dismissWithoutCancel();
        }
    }

    private void openUrlOnUiThread(String url) {
        try {
            Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
            startActivity(intent);
        } catch (ActivityNotFoundException | SecurityException ignored) {
        }
    }

    private void handleIncomingIntentIfPresent(Intent intent) {
        if (intent == null || !Intent.ACTION_VIEW.equals(intent.getAction())) {
            return;
        }
        Uri uri = intent.getData();
        if (uri == null) {
            return;
        }
        String scheme = uri.getScheme();
        if ("io.github.alexispurslane".equalsIgnoreCase(scheme)) {
            if (uri.getAuthority() == null && "/oauth/callback".equals(uri.getPath())) {
                nativeOnOAuthCallbackUrl(uri.toString());
            }
            return;
        }
        if ("folio".equalsIgnoreCase(scheme)) {
            if ("oauth".equalsIgnoreCase(uri.getHost())) {
                nativeOnOAuthCallbackUrl(uri.toString());
            }
            return;
        }
        tryTakePersistableReadWritePermission(uri, intent);
        String uriStr = uri.toString();
        readUriAsync(uri, (name, bytes) -> nativeOnExternalBytes(name, bytes, uriStr));
    }

    private void tryTakePersistableReadWritePermission(Uri uri, Intent sourceIntent) {
        if (uri == null || !"content".equalsIgnoreCase(uri.getScheme())) {
            return;
        }
        int rwFlags = Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION;
        int grantedFlags = sourceIntent != null ? (sourceIntent.getFlags() & rwFlags) : rwFlags;
        int firstAttempt = grantedFlags != 0 ? grantedFlags : rwFlags;
        try {
            getContentResolver().takePersistableUriPermission(uri, firstAttempt);
            return;
        } catch (SecurityException | IllegalArgumentException ignored) {
        }
        if ((firstAttempt & Intent.FLAG_GRANT_WRITE_URI_PERMISSION) != 0) {
            try {
                getContentResolver()
                        .takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
            } catch (SecurityException | IllegalArgumentException ignored) {
            }
        }
    }

    private OutputStream openOutputStreamForWrite(Uri uri) throws IOException {
        for (String mode : new String[]{"wt", "rwt", "w"}) {
            try {
                OutputStream out = getContentResolver().openOutputStream(uri, mode);
                if (out != null) {
                    return out;
                }
            } catch (UnsupportedOperationException ignored) {
            }
        }
        throw new IOException("ContentResolver returned null OutputStream");
    }

    private static String errorMessageOrClass(Throwable error) {
        String msg = error.getMessage();
        if (msg != null && !msg.trim().isEmpty()) {
            return msg;
        }
        return error.getClass().getSimpleName();
    }

    private interface BytesCallback {
        void onBytes(String displayName, byte[] data);
    }

    private void readUriAsync(Uri uri, BytesCallback callback) {
        final String displayName = resolveDisplayName(uri);
        Thread worker = new Thread(() -> {
            try (InputStream in = getContentResolver().openInputStream(uri)) {
                if (in == null) {
                    return;
                }
                byte[] bytes = readAllBytes(in);
                callback.onBytes(displayName, bytes);
            } catch (IOException | SecurityException ignored) {
            }
        }, "folio-android-saf-read");
        worker.setDaemon(true);
        worker.start();
    }

    private void writeUriAsync(
            Uri parsedUri,
            String uriStr,
            byte[] bytes,
            long docId,
            long docVersion,
            boolean fallbackSaveAsOnSecurity) {
        Thread worker = new Thread(() -> {
            try {
                Uri uri = parsedUri != null ? parsedUri : Uri.parse(uriStr);
                try (OutputStream out = openOutputStreamForWrite(uri)) {
                    out.write(bytes);
                    out.flush();
                }
                if (docId != 0L) {
                    String displayName = resolveDisplayName(uri);
                    nativeOnHostSaveResult(
                            docId, docVersion, HOST_SAVE_WRITTEN, uriStr, displayName, null);
                }
            } catch (SecurityException e) {
                if (docId != 0L) {
                    if (fallbackSaveAsOnSecurity) {
                        nativeOnHostSaveResult(
                                docId, docVersion, HOST_SAVE_FALLBACK_SAVE_AS, null, null, null);
                    } else {
                        nativeOnHostSaveResult(
                                docId,
                                docVersion,
                                HOST_SAVE_FAILED,
                                null,
                                null,
                                errorMessageOrClass(e));
                    }
                }
            } catch (IOException | RuntimeException e) {
                if (docId != 0L) {
                    nativeOnHostSaveResult(
                            docId,
                            docVersion,
                            HOST_SAVE_FAILED,
                            null,
                            null,
                            errorMessageOrClass(e));
                }
            }
        }, "folio-android-saf-write");
        worker.setDaemon(true);
        worker.start();
    }

    private String resolveDisplayName(Uri uri) {
        try (Cursor cursor = getContentResolver().query(
                uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                int col = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (col >= 0) {
                    String name = cursor.getString(col);
                    if (name != null && !name.isEmpty()) {
                        return name;
                    }
                }
            }
        } catch (RuntimeException ignored) {
        }
        String seg = uri.getLastPathSegment();
        if (seg != null && !seg.isEmpty()) {
            int slash = Math.max(seg.lastIndexOf('/'), seg.lastIndexOf(':'));
            String leaf = slash >= 0 ? seg.substring(slash + 1) : seg;
            if (!leaf.isEmpty()) {
                return leaf;
            }
        }
        return "Document.md";
    }

    private static byte[] readAllBytes(InputStream in) throws IOException {
        ByteArrayOutputStream buffer = new ByteArrayOutputStream();
        byte[] chunk = new byte[16384];
        int read;
        while ((read = in.read(chunk)) != -1) {
            buffer.write(chunk, 0, read);
        }
        return buffer.toByteArray();
    }
}
