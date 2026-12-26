package dev.alexispurslane.folio;

import android.app.Dialog;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.ColorDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.view.Window;
import android.view.WindowInsetsController;
import android.webkit.CookieManager;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * Auth-only modal dialog hosting an Android {@link WebView} for OAuth sign-in flows whose
 * provider locks the redirect URI to an HTTPS page (such as Mozilla Accounts FxA).
 */
public final class FolioOAuthSheetDialog extends Dialog {
    public interface Callback {
        void onCallbackUrl(String url);
    }

    private static final String LIGHT_BG = "#FAF9F6";
    private static final String LIGHT_TITLE = "#1C1B1A";
    private static final String LIGHT_CANCEL = "#1D4ED8";
    private static final String LIGHT_BORDER = "#E5E2DC";

    private static final String DARK_BG = "#1A1918";
    private static final String DARK_TITLE = "#ECE9E2";
    private static final String DARK_CANCEL = "#93C5FD";
    private static final String DARK_BORDER = "#2E2C29";

    private final String authUrl;
    private final String redirectPrefix;
    private final boolean isDark;
    private final Callback callback;
    private final Runnable onCancelled;

    private WebView webView;
    private boolean callbackDelivered = false;
    private boolean cancelNotified = false;
    private boolean cleanedUp = false;

    public FolioOAuthSheetDialog(
            Context context,
            String authUrl,
            String redirectPrefix,
            boolean isDark,
            Callback callback,
            Runnable onCancelled) {
        super(
                context,
                isDark
                        ? android.R.style.Theme_DeviceDefault_NoActionBar
                        : android.R.style.Theme_DeviceDefault_Light_NoActionBar);
        this.authUrl = authUrl;
        this.redirectPrefix = redirectPrefix;
        this.isDark = isDark;
        this.callback = callback;
        this.onCancelled = onCancelled;
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        requestWindowFeature(Window.FEATURE_NO_TITLE);

        int bgColor = Color.parseColor(isDark ? DARK_BG : LIGHT_BG);
        int titleColor = Color.parseColor(isDark ? DARK_TITLE : LIGHT_TITLE);
        int cancelColor = Color.parseColor(isDark ? DARK_CANCEL : LIGHT_CANCEL);
        int borderColor = Color.parseColor(isDark ? DARK_BORDER : LIGHT_BORDER);

        LinearLayout root = new LinearLayout(getContext());
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(bgColor);
        root.setFitsSystemWindows(true);
        root.setLayoutParams(new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT));

        LinearLayout topBar = new LinearLayout(getContext());
        topBar.setOrientation(LinearLayout.HORIZONTAL);
        topBar.setGravity(Gravity.CENTER_VERTICAL);
        int padH = dp(16);
        int padV = dp(8);
        topBar.setPadding(padH, padV, padH, padV);
        topBar.setMinimumHeight(dp(52));

        TextView titleView = new TextView(getContext());
        titleView.setText("Sign in to Mozilla Accounts");
        titleView.setTextColor(titleColor);
        titleView.setTextSize(16f);
        titleView.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        titleView.setSingleLine(true);
        titleView.setEllipsize(TextUtils.TruncateAt.END);
        LinearLayout.LayoutParams titleParams = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.0f);
        titleParams.setMarginEnd(dp(12));
        topBar.addView(titleView, titleParams);

        Button cancelButton = new Button(getContext());
        cancelButton.setText("Cancel");
        cancelButton.setAllCaps(false);
        cancelButton.setTextColor(cancelColor);
        cancelButton.setTextSize(15f);
        cancelButton.setBackgroundColor(Color.TRANSPARENT);
        cancelButton.setMinimumHeight(dp(44));
        cancelButton.setMinimumWidth(0);
        cancelButton.setPadding(dp(8), 0, dp(4), 0);
        cancelButton.setOnClickListener(v -> dismiss());
        topBar.addView(
                cancelButton,
                new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT));

        root.addView(
                topBar,
                new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT));

        View divider = new View(getContext());
        divider.setBackgroundColor(borderColor);
        root.addView(
                divider,
                new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        Math.max(1, dp(1))));

        webView = new WebView(getContext());
        configureWebView(webView);
        root.addView(
                webView,
                new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        0,
                        1.0f));

        setContentView(root);
        configureWindow(bgColor);

        if (matchesCallback(authUrl)) {
            deliverCallbackAndDismiss(authUrl);
        } else if (isAllowedHttpsUrl(authUrl)) {
            webView.loadUrl(authUrl);
        } else {
            root.post(this::dismiss);
        }
    }

    private void configureWebView(WebView view) {
        WebSettings settings = view.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setSupportMultipleWindows(false);
        settings.setJavaScriptCanOpenWindowsAutomatically(false);
        CookieManager.getInstance().setAcceptCookie(true);

        view.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest request) {
                Uri uri = request != null ? request.getUrl() : null;
                String url = uri != null ? uri.toString() : null;
                if (matchesCallback(url)) {
                    deliverCallbackAndDismiss(url);
                    return true;
                }
                return !isAllowedHttpsUrl(url);
            }

            @Override
            public void onPageStarted(WebView v, String url, Bitmap favicon) {
                if (matchesCallback(url)) {
                    deliverCallbackAndDismiss(url);
                    return;
                }
                if (!"about:blank".equals(url) && !isAllowedHttpsUrl(url)) {
                    v.stopLoading();
                    return;
                }
                super.onPageStarted(v, url, favicon);
            }
        });
    }

    private void configureWindow(int bgColor) {
        Window window = getWindow();
        if (window == null) {
            return;
        }
        window.setLayout(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT);
        window.setBackgroundDrawable(new ColorDrawable(bgColor));
        if (Build.VERSION.SDK_INT >= 30) {
            View decor = window.getDecorView();
            WindowInsetsController ctl = decor != null ? decor.getWindowInsetsController() : null;
            if (ctl != null) {
                int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                ctl.setSystemBarsAppearance(isDark ? 0 : mask, mask);
            }
        }
    }

    private boolean matchesCallback(String url) {
        if (url == null || url.isEmpty()) {
            return false;
        }
        if (redirectPrefix != null && !redirectPrefix.isEmpty() && url.startsWith(redirectPrefix)) {
            return true;
        }
        String scheme = Uri.parse(url).getScheme();
        return "io.github.alexispurslane".equalsIgnoreCase(scheme)
                || "folio".equalsIgnoreCase(scheme);
    }

    private static boolean isAllowedHttpsUrl(String url) {
        if (url == null || !url.regionMatches(true, 0, "https://", 0, 8)) {
            return false;
        }
        String scheme = Uri.parse(url).getScheme();
        return "https".equalsIgnoreCase(scheme);
    }

    private void deliverCallbackAndDismiss(String url) {
        if (callbackDelivered) {
            return;
        }
        callbackDelivered = true;
        WebView view = webView;
        if (view != null) {
            view.stopLoading();
        }
        if (callback != null) {
            callback.onCallbackUrl(url);
        }
        if (view != null) {
            view.post(this::dismiss);
        } else {
            dismiss();
        }
    }

    public void dismissWithoutCancel() {
        cancelNotified = true;
        dismiss();
    }

    @Override
    public void dismiss() {
        cleanup();
        if (isShowing()) {
            try {
                super.dismiss();
            } catch (IllegalArgumentException ignored) {
            }
        }
    }

    @Override
    protected void onStop() {
        cleanup();
        super.onStop();
    }

    private void notifyCancelledOnceIfNeeded() {
        if (callbackDelivered || cancelNotified) {
            return;
        }
        cancelNotified = true;
        if (onCancelled != null) {
            onCancelled.run();
        }
    }

    private void cleanup() {
        if (cleanedUp) {
            notifyCancelledOnceIfNeeded();
            return;
        }
        cleanedUp = true;
        WebView view = webView;
        webView = null;
        if (view != null) {
            view.setWebViewClient(new WebViewClient());
            view.stopLoading();
            view.loadUrl("about:blank");
            ViewParent parent = view.getParent();
            if (parent instanceof ViewGroup) {
                ((ViewGroup) parent).removeView(view);
            }
            view.removeAllViews();
            view.destroy();
        }
        notifyCancelledOnceIfNeeded();
    }

    private int dp(int value) {
        float density = Math.max(getContext().getResources().getDisplayMetrics().density, 1.0f);
        return Math.round(value * density);
    }
}
