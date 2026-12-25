package dev.alexispurslane.folio;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.util.Base64;
import android.util.Log;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.inputmethod.InputMethodManager;
import android.webkit.ConsoleMessage;
import android.webkit.JavascriptInterface;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.HashMap;
import java.util.Locale;
import java.util.Map;

/**
 * Lightweight native Android wrapper hosting Folio's full Rust WebAssembly + WebGPU/WebGL2
 * application bundle over a virtual HTTPS asset origin with native Storage Access Framework
 * file open/save, clipboard, system bar theming, and IME/safe-area inset bridging.
 */
public final class MainActivity extends Activity {
    private static final String VIRTUAL_HOST = "appassets.folio.local";
    private static final String START_URL = "https://" + VIRTUAL_HOST + "/index.html";
    private static final int REQ_OPEN_FILE = 1001;
    private static final int REQ_SAVE_FILE = 1002;

    private WebView webView;
    private ValueCallback<Uri[]> pendingFileChooser;
    private byte[] pendingSaveBytes;
    private OnBackInvokedCallback backCallback;
    private volatile String latestInsetsJson = "{\"top\":0,\"right\":0,\"bottom\":0,\"left\":0,\"imeBottom\":0}";
    private final Runnable pendingShowImeRunnable = () -> {
        if (webView != null) {
            webView.requestFocus();
            InputMethodManager imm =
                    (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm != null) {
                imm.showSoftInput(webView, 0);
            }
        }
    };

    @SuppressLint({"SetJavaScriptEnabled", "AddJavascriptInterface"})
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        Window window = getWindow();
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false);
        }

        webView = new WebView(this);
        webView.setBackgroundColor(Color.parseColor("#FAF9F6"));
        webView.setFocusable(true);
        webView.setFocusableInTouchMode(true);
        webView.setOverScrollMode(View.OVER_SCROLL_NEVER);
        webView.setHorizontalScrollBarEnabled(false);
        webView.setVerticalScrollBarEnabled(false);

        WebSettings settings = webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setMediaPlaybackRequiresUserGesture(false);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(true);
        settings.setSupportZoom(false);
        settings.setBuiltInZoomControls(false);
        settings.setDisplayZoomControls(false);

        webView.addJavascriptInterface(new FolioAndroidHost(), "FolioAndroidHost");
        webView.setWebViewClient(new AssetWebViewClient());
        webView.setWebChromeClient(new FolioChromeClient());

        installInsetsBridge(webView);
        installBackBridge();

        setContentView(webView);
        webView.requestFocus();
        applyBarAppearance("#FAF9F6", false);
        webView.loadUrl(START_URL);
        handleViewIntentIfPresent(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleViewIntentIfPresent(intent);
    }

    private void handleViewIntentIfPresent(Intent intent) {
        if (intent == null || !Intent.ACTION_VIEW.equals(intent.getAction())) {
            return;
        }
        Uri uri = intent.getData();
        if (uri == null) {
            return;
        }
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            if (in == null) {
                return;
            }
            byte[] data = readAllBytes(in);
            String b64 = Base64.encodeToString(data, Base64.NO_WRAP);
            String seg = uri.getLastPathSegment();
            final String name = (seg != null && !seg.isEmpty()) ? seg : "Document.md";
            final String js = "if (window.__folioOpenExternalBytes) { window.__folioOpenExternalBytes("
                    + quoteJs(name) + ", " + quoteJs(b64) + "); }";
            webView.postDelayed(() -> webView.evaluateJavascript(js, null), 600);
        } catch (IOException ignored) {
        }
    }

    private void installInsetsBridge(View target) {
        target.setOnApplyWindowInsetsListener((v, windowInsets) -> {
            float density = Math.max(getResources().getDisplayMetrics().density, 1.0f);
            int topPx;
            int rightPx;
            int bottomPx;
            int leftPx;
            int imeBottomPx;

            if (Build.VERSION.SDK_INT >= 30) {
                Insets bars = windowInsets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                Insets ime = windowInsets.getInsets(WindowInsets.Type.ime());
                topPx = bars.top;
                rightPx = bars.right;
                bottomPx = bars.bottom;
                leftPx = bars.left;
                imeBottomPx = ime.bottom;
            } else {
                @SuppressWarnings("deprecation")
                int t = windowInsets.getSystemWindowInsetTop();
                @SuppressWarnings("deprecation")
                int r = windowInsets.getSystemWindowInsetRight();
                @SuppressWarnings("deprecation")
                int b = windowInsets.getSystemWindowInsetBottom();
                @SuppressWarnings("deprecation")
                int l = windowInsets.getSystemWindowInsetLeft();
                topPx = t;
                rightPx = r;
                bottomPx = 0;
                leftPx = l;
                imeBottomPx = b;
            }

            final String json = String.format(
                    Locale.US,
                    "{\"top\":%.1f,\"right\":%.1f,\"bottom\":%.1f,\"left\":%.1f,\"imeBottom\":%.1f}",
                    topPx / density,
                    rightPx / density,
                    bottomPx / density,
                    leftPx / density,
                    imeBottomPx / density);
            latestInsetsJson = json;
            final String js = "if (window.__folioSetNativeInsets) { window.__folioSetNativeInsets(" + json + "); }";
            webView.post(() -> webView.evaluateJavascript(js, null));
            return windowInsets;
        });
    }

    private void installBackBridge() {
        if (Build.VERSION.SDK_INT >= 33) {
            backCallback = this::dispatchBackToFolio;
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                    backCallback);
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        dispatchBackToFolio();
    }

    private void dispatchBackToFolio() {
        if (webView == null) {
            finish();
            return;
        }
        webView.evaluateJavascript(
                "(function(){ return Boolean(window.__folioBackPressed && window.__folioBackPressed()); })()",
                result -> {
                    if (!"true".equals(result)) {
                        finish();
                    }
                });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_OPEN_FILE) {
            ValueCallback<Uri[]> cb = pendingFileChooser;
            pendingFileChooser = null;
            if (cb == null) {
                return;
            }
            if (resultCode == Activity.RESULT_OK && data != null && data.getData() != null) {
                cb.onReceiveValue(new Uri[]{data.getData()});
            } else {
                cb.onReceiveValue(null);
            }
        } else if (requestCode == REQ_SAVE_FILE) {
            byte[] bytes = pendingSaveBytes;
            pendingSaveBytes = null;
            if (resultCode == Activity.RESULT_OK && data != null && data.getData() != null && bytes != null) {
                try (OutputStream out = getContentResolver().openOutputStream(data.getData(), "wt")) {
                    if (out != null) {
                        out.write(bytes);
                        out.flush();
                    }
                } catch (IOException ignored) {
                }
            }
        }
    }

    @Override
    protected void onDestroy() {
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
            backCallback = null;
        }
        if (webView != null) {
            webView.destroy();
            webView = null;
        }
        super.onDestroy();
    }

    private void applyBarAppearance(String hexColor, boolean isDark) {
        try {
            int color = Color.parseColor(hexColor);
            Window w = getWindow();
            w.setStatusBarColor(color);
            w.setNavigationBarColor(color);
            if (Build.VERSION.SDK_INT >= 30) {
                View decor = w.getDecorView();
                WindowInsetsController ctl = decor != null ? decor.getWindowInsetsController() : null;
                if (ctl != null) {
                    int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                            | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                    ctl.setSystemBarsAppearance(isDark ? 0 : mask, mask);
                }
            }
        } catch (IllegalArgumentException ignored) {
        }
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

    private static String quoteJs(String raw) {
        String escaped = raw
                .replace("\\", "\\\\")
                .replace("\"", "\\\"")
                .replace("\n", "\\n")
                .replace("\r", "\\r");
        return "\"" + escaped + "\"";
    }

    private static String mimeTypeForPath(String path) {
        String lower = path.toLowerCase(Locale.US);
        if (lower.endsWith(".html")) return "text/html";
        if (lower.endsWith(".js") || lower.endsWith(".mjs")) return "text/javascript";
        if (lower.endsWith(".wasm")) return "application/wasm";
        if (lower.endsWith(".css")) return "text/css";
        if (lower.endsWith(".json") || lower.endsWith(".webmanifest")) return "application/json";
        if (lower.endsWith(".svg")) return "image/svg+xml";
        if (lower.endsWith(".png")) return "image/png";
        if (lower.endsWith(".ttf")) return "font/ttf";
        if (lower.endsWith(".otf")) return "font/otf";
        if (lower.endsWith(".ttc")) return "font/collection";
        if (lower.endsWith(".woff2")) return "font/woff2";
        return "application/octet-stream";
    }

    private final class AssetWebViewClient extends WebViewClient {
        @Override
        public void onPageFinished(WebView view, String url) {
            super.onPageFinished(view, url);
            view.requestApplyInsets();
            final String json = latestInsetsJson;
            view.evaluateJavascript(
                    "if (window.__folioSetNativeInsets) { window.__folioSetNativeInsets(" + json + "); }",
                    null);
        }

        @Override
        public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
            Uri uri = request.getUrl();
            if (uri == null || !"https".equalsIgnoreCase(uri.getScheme())
                    || !VIRTUAL_HOST.equalsIgnoreCase(uri.getHost())) {
                return super.shouldInterceptRequest(view, request);
            }
            String rawPath = uri.getPath();
            if (rawPath == null || rawPath.isEmpty() || "/".equals(rawPath)) {
                rawPath = "/index.html";
            }
            String rel = rawPath.startsWith("/") ? rawPath.substring(1) : rawPath;
            if (rel.contains("..")) {
                return new WebResourceResponse("text/plain", "utf-8", 403, "Forbidden", null, null);
            }
            String assetPath = "web/" + rel;
            try {
                InputStream stream = getAssets().open(assetPath);
                String mime = mimeTypeForPath(rel);
                Map<String, String> headers = new HashMap<>();
                headers.put("Cross-Origin-Opener-Policy", "same-origin");
                headers.put("Cross-Origin-Embedder-Policy", "require-corp");
                headers.put("Cache-Control", "no-cache");
                String encoding = mime.startsWith("text/") || "application/json".equals(mime) ? "utf-8" : null;
                return new WebResourceResponse(mime, encoding, 200, "OK", headers, stream);
            } catch (IOException e) {
                return new WebResourceResponse("text/plain", "utf-8", 404, "Not Found", null, null);
            }
        }
    }

    private final class FolioChromeClient extends WebChromeClient {
        @Override
        public boolean onConsoleMessage(ConsoleMessage consoleMessage) {
            if (consoleMessage != null) {
                String msg = consoleMessage.message()
                        + " (" + consoleMessage.sourceId() + ":" + consoleMessage.lineNumber() + ")";
                ConsoleMessage.MessageLevel level = consoleMessage.messageLevel();
                if (level == ConsoleMessage.MessageLevel.ERROR) {
                    Log.e("FolioWeb", msg);
                } else if (level == ConsoleMessage.MessageLevel.WARNING) {
                    Log.w("FolioWeb", msg);
                } else {
                    Log.i("FolioWeb", msg);
                }
            }
            return true;
        }

        @Override
        public boolean onShowFileChooser(
                WebView view,
                ValueCallback<Uri[]> filePathCallback,
                FileChooserParams fileChooserParams) {
            if (pendingFileChooser != null) {
                pendingFileChooser.onReceiveValue(null);
            }
            pendingFileChooser = filePathCallback;
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            startActivityForResult(Intent.createChooser(intent, "Open document"), REQ_OPEN_FILE);
            return true;
        }
    }

    public final class FolioAndroidHost {
        @JavascriptInterface
        public void saveDocumentBase64(String suggestedName, String mimeType, String base64Bytes) {
            if (base64Bytes == null) {
                return;
            }
            pendingSaveBytes = Base64.decode(base64Bytes, Base64.DEFAULT);
            runOnUiThread(() -> {
                Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                String cleanMime = (mimeType != null && mimeType.contains(";"))
                        ? mimeType.substring(0, mimeType.indexOf(';')).trim()
                        : (mimeType != null && !mimeType.isEmpty() ? mimeType : "text/markdown");
                intent.setType(cleanMime);
                intent.putExtra(Intent.EXTRA_TITLE,
                        (suggestedName != null && !suggestedName.isEmpty()) ? suggestedName : "Untitled.md");
                startActivityForResult(intent, REQ_SAVE_FILE);
            });
        }

        @JavascriptInterface
        public void writeClipboard(String text) {
            runOnUiThread(() -> {
                ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
                if (cm != null) {
                    cm.setPrimaryClip(ClipData.newPlainText("Folio", text != null ? text : ""));
                }
            });
        }

        @JavascriptInterface
        public String readClipboard() {
            ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm == null || !cm.hasPrimaryClip()) {
                return "";
            }
            ClipData clip = cm.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return "";
            }
            CharSequence seq = clip.getItemAt(0).coerceToText(MainActivity.this);
            return seq != null ? seq.toString() : "";
        }

        @JavascriptInterface
        public String getNativeInsetsJson() {
            return latestInsetsJson;
        }

        @JavascriptInterface
        public void showSoftKeyboard() {
            runOnUiThread(() -> {
                if (webView != null) {
                    webView.removeCallbacks(pendingShowImeRunnable);
                    // Wait 45 ms for Blink's Mojo TextInputStateChanged (inputType 0x2c0a1)
                    // to reach WebView's ImeAdapterImpl before requesting showSoftInput.
                    webView.postDelayed(pendingShowImeRunnable, 45);
                }
            });
        }

        @JavascriptInterface
        public void hideSoftKeyboard() {
            runOnUiThread(() -> {
                if (webView != null) {
                    webView.removeCallbacks(pendingShowImeRunnable);
                    InputMethodManager imm =
                            (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
                    if (imm != null) {
                        imm.hideSoftInputFromWindow(webView.getWindowToken(), 0);
                    }
                }
            });
        }

        @JavascriptInterface
        public void setStatusBarAppearance(String hexColor, boolean isDark) {
            runOnUiThread(() -> {
                applyBarAppearance(hexColor, isDark);
                if (webView != null) {
                    try {
                        webView.setBackgroundColor(Color.parseColor(hexColor));
                    } catch (IllegalArgumentException ignored) {
                    }
                }
            });
        }
    }
}
