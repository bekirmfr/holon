package io.github.bekirmfr.holon;

import android.Manifest;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Typeface;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * The editor holon serves, in a web view: shown once holon answers on 127.0.0.1. Until then, and
 * if holon stops, what holon wrote, with a button to start it again. While holon has no admin
 * yet, a strip above the editor shows the setup code the editor asks for.
 */
public final class MainActivity extends Activity {
    private static final int PICK_FILE = 1;
    private static final long EVERY_MS = 1000;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService asking = Executors.newSingleThreadExecutor();

    private WebView web;
    private ScrollView statusScroll;
    private TextView status;
    private Button again;
    private TextView setupStrip;
    private boolean editorShown;
    private ValueCallback<Uri[]> picked;

    private final Runnable watch = new Runnable() {
        @Override
        public void run() {
            check();
            main.postDelayed(this, EVERY_MS);
        }
    };

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        setContentView(layout());
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 0);
        }
        EngineService.start(this);
        if (saved != null) web.restoreState(saved);
    }

    @Override
    protected void onResume() {
        super.onResume();
        main.post(watch);
    }

    @Override
    protected void onPause() {
        main.removeCallbacks(watch);
        super.onPause();
    }

    @Override
    protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        web.saveState(out);
    }

    @Override
    protected void onDestroy() {
        asking.shutdownNow();
        web.destroy();
        super.onDestroy();
    }

    @Override
    public void onBackPressed() {
        if (editorShown && web.canGoBack()) web.goBack();
        else super.onBackPressed();
    }

    private View layout() {
        int pad = dp(12);

        setupStrip = new TextView(this);
        setupStrip.setPadding(pad, pad, pad, pad);
        setupStrip.setBackgroundColor(Color.parseColor("#2B3A55"));
        setupStrip.setTextColor(Color.WHITE);
        setupStrip.setVisibility(View.GONE);
        setupStrip.setOnClickListener(v -> {
            ClipboardManager clipboard = getSystemService(ClipboardManager.class);
            ClipData clip = ClipData.newPlainText("Holon setup code", EngineService.setupCode(this));
            // Marked sensitive, so Android 13+ doesn't show it in its clipboard preview.
            if (Build.VERSION.SDK_INT >= 33) {
                android.os.PersistableBundle extras = new android.os.PersistableBundle();
                extras.putBoolean(android.content.ClipDescription.EXTRA_IS_SENSITIVE, true);
                clip.getDescription().setExtras(extras);
            }
            clipboard.setPrimaryClip(clip);
            Toast.makeText(this, "Setup code copied", Toast.LENGTH_SHORT).show();
        });

        status = new TextView(this);
        status.setTypeface(Typeface.MONOSPACE);
        status.setTextSize(12);
        status.setTextColor(Color.parseColor("#D8DEE9"));
        status.setPadding(pad, pad, pad, pad);
        status.setTextIsSelectable(true);
        statusScroll = new ScrollView(this);
        statusScroll.setBackgroundColor(Color.parseColor("#1F2430"));
        statusScroll.addView(status);

        again = new Button(this);
        again.setText("Start Holon again");
        again.setVisibility(View.GONE);
        again.setOnClickListener(v -> {
            again.setVisibility(View.GONE);
            EngineService.start(this);
        });

        web = new WebView(this);
        WebSettings settings = web.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        // The editor is all it shows: nothing on the phone's own storage is read through it.
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        web.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri uri = request.getUrl();
                if (isHolon(uri)) return false;
                // Any other page (the docs, a provider's sign-in) opens in the phone's browser.
                try {
                    startActivity(new Intent(Intent.ACTION_VIEW, uri));
                } catch (ActivityNotFoundException ignored) {
                    Toast.makeText(MainActivity.this, "No app opens " + uri, Toast.LENGTH_LONG).show();
                }
                return true;
            }
        });
        web.setWebChromeClient(new WebChromeClient() {
            // The editor's "open a file": the phone's own file picker.
            @Override
            public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) {
                if (picked != null) picked.onReceiveValue(null);
                picked = callback;
                try {
                    startActivityForResult(params.createIntent(), PICK_FILE);
                } catch (ActivityNotFoundException e) {
                    picked = null;
                    return false;
                }
                return true;
            }
        });
        web.setVisibility(View.GONE);

        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        column.setBackgroundColor(Color.parseColor("#1F2430"));
        // Kept clear of the status bar, the navigation bar and the keyboard, which Android 15
        // draws the app under.
        column.setOnApplyWindowInsetsListener((v, insets) -> {
            if (Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.ime());
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            } else {
                v.setPadding(insets.getSystemWindowInsetLeft(), insets.getSystemWindowInsetTop(), insets.getSystemWindowInsetRight(), insets.getSystemWindowInsetBottom());
            }
            return insets;
        });
        column.addView(setupStrip, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        column.addView(again, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        column.addView(statusScroll, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
        column.addView(web, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
        again.setGravity(Gravity.CENTER);
        return column;
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request == PICK_FILE && picked != null) {
            picked.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(result, data));
            picked = null;
            return;
        }
        super.onActivityResult(request, result, data);
    }

    private boolean isHolon(Uri uri) {
        return "http".equals(uri.getScheme()) && ("127.0.0.1:" + uri.getPort()).equals(EngineService.address(this));
    }

    /** Each second: whether holon runs, and whether it answers and still needs its admin. */
    private void check() {
        EngineService.State state = EngineService.state();
        if (state == EngineService.State.EXITED || state == EngineService.State.STOPPED) {
            showStatus("Holon isn't running" + (EngineService.exitedWith().isEmpty() ? "" : ": " + EngineService.exitedWith()));
            again.setVisibility(View.VISIBLE);
            return;
        }
        again.setVisibility(View.GONE);
        if (!editorShown) showStatus("Starting Holon…");
        asking.execute(() -> {
            Boolean needsSetup = needsSetup(EngineService.url(this));
            main.post(() -> answered(needsSetup));
        });
    }

    private void answered(Boolean needsSetup) {
        if (needsSetup == null) return;
        if (!editorShown) {
            editorShown = true;
            statusScroll.setVisibility(View.GONE);
            web.setVisibility(View.VISIBLE);
            if (web.getUrl() == null) web.loadUrl(EngineService.url(this));
        }
        if (needsSetup) {
            setupStrip.setText("First time here? The editor asks for a setup code to make you this phone's admin. Yours is  "
                    + EngineService.setupCode(this) + "  (tap to copy)");
            setupStrip.setVisibility(View.VISIBLE);
        } else {
            setupStrip.setVisibility(View.GONE);
        }
    }

    private void showStatus(String headline) {
        if (editorShown) {
            editorShown = false;
            web.setVisibility(View.GONE);
            statusScroll.setVisibility(View.VISIBLE);
            setupStrip.setVisibility(View.GONE);
        }
        // Only when there's something new, so text being read or selected stays put.
        String text = headline + "\n\n" + EngineService.output();
        if (text.contentEquals(status.getText())) return;
        status.setText(text);
        statusScroll.post(() -> statusScroll.fullScroll(View.FOCUS_DOWN));
    }

    /** holon's GET /auth/state: whether it still needs its first admin; null if it doesn't answer yet. */
    private static Boolean needsSetup(String url) {
        HttpURLConnection connection = null;
        try {
            connection = (HttpURLConnection) new URL(url + "auth/state").openConnection();
            connection.setConnectTimeout(500);
            connection.setReadTimeout(2000);
            if (connection.getResponseCode() != 200) return null;
            StringBuilder text = new StringBuilder();
            try (BufferedReader body = new BufferedReader(new InputStreamReader(connection.getInputStream(), StandardCharsets.UTF_8))) {
                String line;
                while ((line = body.readLine()) != null) text.append(line);
            }
            return new JSONObject(text.toString()).optBoolean("setup", false);
        } catch (Exception e) {
            return null;
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }
}
