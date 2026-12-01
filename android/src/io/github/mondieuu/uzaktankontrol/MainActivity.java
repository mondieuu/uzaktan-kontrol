package io.github.mondieuu.uzaktankontrol;

import android.app.Activity;
import android.app.DownloadManager;
import android.app.PendingIntent;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageInstaller;
import android.graphics.Insets;
import android.net.Uri;
import android.net.http.SslError;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.text.InputType;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.webkit.CookieManager;
import android.webkit.JavascriptInterface;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.SslErrorHandler;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;

/**
 * Bilgisayardaki Uzaktan Kontrol sunucusunun arayuzunu tam ekran bir WebView icinde acar.
 * Arayuzun kendisi bilgisayardan gelir; bu uygulama adresi saklar, tam ekran / yatay
 * modu yonetir, dosya yukleme-indirmeyi saglar ve GitHub'dan kendini gunceller.
 */
public class MainActivity extends Activity {
    static final String REPO = "mondieuu/uzaktan-kontrol";
    static final String APK_ASSET = "uzaktan-kontrol.apk";
    static final String ACTION_INSTALL = "io.github.mondieuu.uzaktankontrol.INSTALL_STATUS";
    static final int REQ_FILE = 7;
    static final int BG = 0xFF0E1116;

    private SharedPreferences prefs;
    private FrameLayout root;
    private WebView web;
    private View setupView;
    private ValueCallback<Uri[]> fileCallback;
    private String serverUrl;
    private boolean gameMode;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        prefs = getSharedPreferences("uk", MODE_PRIVATE);
        Window w = getWindow();
        w.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        w.setDecorFitsSystemWindows(false);

        root = new FrameLayout(this);
        root.setBackgroundColor(BG);
        // Kenardan kenara cizim: klavye ve sistem cubuklari icin boslugu kendimiz veririz.
        root.setOnApplyWindowInsetsListener((v, in) -> {
            Insets ime = in.getInsets(WindowInsets.Type.ime());
            Insets bars = gameMode
                    ? Insets.NONE
                    : in.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            v.setPadding(bars.left, bars.top, bars.right, Math.max(ime.bottom, bars.bottom));
            return WindowInsets.CONSUMED;
        });
        setContentView(root);

        serverUrl = prefs.getString("url", null);
        if (serverUrl == null) {
            showSetup(null);
        } else {
            openServer();
        }
        handleInstallStatus(getIntent());
        checkUpdate();
    }

    // ───────────── adres ekrani ─────────────

    private int dp(int v) {
        return (int) TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v, getResources().getDisplayMetrics());
    }

    private void showSetup(String message) {
        if (setupView != null) {
            root.removeView(setupView);
        }
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setGravity(Gravity.CENTER);
        box.setBackgroundColor(BG);
        box.setPadding(dp(28), dp(28), dp(28), dp(28));
        box.setClickable(true);

        TextView title = new TextView(this);
        title.setText("Uzaktan Kontrol");
        title.setTextSize(24);
        title.setTextColor(0xFFE6E9EE);
        title.setGravity(Gravity.CENTER);
        box.addView(title);

        TextView hint = new TextView(this);
        hint.setText(message != null ? message
                : "Bilgisayardaki program penceresinde yazan adresi girin.\nTelefonda Tailscale açık olmalı.");
        hint.setTextSize(14);
        hint.setTextColor(message != null ? 0xFFFF8A8A : 0xFF8B94A3);
        hint.setGravity(Gravity.CENTER);
        hint.setPadding(0, dp(12), 0, dp(20));
        box.addView(hint);

        final EditText input = new EditText(this);
        input.setHint("https://bilgisayar.xxxx.ts.net:8766");
        input.setText(serverUrl != null ? serverUrl : "https://");
        input.setSingleLine(true);
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        input.setImeOptions(EditorInfo.IME_ACTION_GO);
        input.setTextColor(0xFFE6E9EE);
        input.setHintTextColor(0xFF5B6472);
        box.addView(input, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        Button go = new Button(this);
        go.setText("Bağlan");
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.topMargin = dp(14);
        box.addView(go, lp);

        TextView ver = new TextView(this);
        ver.setText("Sürüm " + versionName());
        ver.setTextSize(12);
        ver.setTextColor(0xFF5B6472);
        ver.setGravity(Gravity.CENTER);
        ver.setPadding(0, dp(18), 0, 0);
        box.addView(ver);

        final Runnable connect = () -> {
            String u = input.getText().toString().trim();
            if (u.isEmpty() || u.equals("https://") || u.equals("http://")) {
                return;
            }
            if (!u.startsWith("http://") && !u.startsWith("https://")) {
                u = "https://" + u;
            }
            serverUrl = u;
            prefs.edit().putString("url", u).apply();
            root.removeView(setupView);
            setupView = null;
            openServer();
        };
        go.setOnClickListener(v -> connect.run());
        input.setOnEditorActionListener((v, actionId, ev) -> {
            connect.run();
            return true;
        });

        setupView = box;
        root.addView(box, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        setGame(false);
    }

    // ───────────── WebView ─────────────

    private void openServer() {
        if (web == null) {
            web = new WebView(this);
            web.setBackgroundColor(BG);
            WebSettings s = web.getSettings();
            s.setJavaScriptEnabled(true);
            s.setDomStorageEnabled(true);
            s.setMediaPlaybackRequiresUserGesture(false);
            s.setSupportZoom(false);
            s.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
            s.setAllowFileAccess(false);
            s.setAllowContentAccess(false);
            CookieManager.getInstance().setAcceptCookie(true);
            web.setOverScrollMode(View.OVER_SCROLL_NEVER);
            web.addJavascriptInterface(new Bridge(), "UKApp");
            web.setWebViewClient(new Client());
            web.setWebChromeClient(new Chrome());
            web.setDownloadListener((url, userAgent, disposition, mime, length) -> download(url, mime));
            root.addView(web, 0, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        }
        web.loadUrl(serverUrl);
    }

    private boolean sameHost(Uri u) {
        Uri base = Uri.parse(serverUrl);
        return base.getHost() != null && base.getHost().equalsIgnoreCase(u.getHost());
    }

    private class Client extends WebViewClient {
        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            Uri u = request.getUrl();
            if (sameHost(u)) {
                return false;
            }
            // Sunucu disindaki baglantilar uygulamanin icinde acilmaz.
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, u));
            } catch (Exception ignored) {
            }
            return true;
        }

        @Override
        public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
            if (request.isForMainFrame()) {
                view.loadUrl("about:blank");
                showSetup("Bağlanılamadı: " + error.getDescription()
                        + "\n\nTelefonda Tailscale açık mı? Bilgisayarda program çalışıyor mu?");
            }
        }

        @Override
        public void onReceivedSslError(WebView view, SslErrorHandler handler, SslError error) {
            // Sertifika hatalari asla yok sayilmaz.
            handler.cancel();
            if (error.getUrl() != null && sameHost(Uri.parse(error.getUrl()))) {
                view.loadUrl("about:blank");
                showSetup("Güvenli bağlantı kurulamadı (sertifika hatası).\nAdresi kontrol edin.");
            }
        }

        @Override
        public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
            root.removeView(view);
            view.destroy();
            web = null;
            if (setupView == null) {
                openServer();
            }
            return true;
        }
    }

    private class Chrome extends WebChromeClient {
        @Override
        public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) {
            if (fileCallback != null) {
                fileCallback.onReceiveValue(null);
            }
            fileCallback = callback;
            try {
                Intent i = new Intent(Intent.ACTION_GET_CONTENT);
                i.addCategory(Intent.CATEGORY_OPENABLE);
                i.setType("*/*");
                i.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
                startActivityForResult(Intent.createChooser(i, "Dosya seç"), REQ_FILE);
            } catch (Exception e) {
                fileCallback = null;
                return false;
            }
            return true;
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != REQ_FILE || fileCallback == null) {
            return;
        }
        Uri[] uris = null;
        if (result == RESULT_OK && data != null) {
            ClipData clip = data.getClipData();
            if (clip != null && clip.getItemCount() > 0) {
                uris = new Uri[clip.getItemCount()];
                for (int i = 0; i < uris.length; i++) {
                    uris[i] = clip.getItemAt(i).getUri();
                }
            } else if (data.getData() != null) {
                uris = new Uri[]{data.getData()};
            }
        }
        fileCallback.onReceiveValue(uris);
        fileCallback = null;
    }

    /** Dosya indirme: oturum cerezini ekleyip sistemin indirme yoneticisine verir. */
    private void download(String url, String mime) {
        try {
            Uri u = Uri.parse(url);
            if (!sameHost(u)) {
                return;
            }
            String name = "indirilen";
            String path = u.getQueryParameter("path");
            if (path != null) {
                int cut = Math.max(path.lastIndexOf('\\'), path.lastIndexOf('/'));
                String n = path.substring(cut + 1).trim();
                if (!n.isEmpty()) {
                    name = n;
                }
            }
            DownloadManager.Request r = new DownloadManager.Request(u);
            String cookie = CookieManager.getInstance().getCookie(url);
            if (cookie != null) {
                r.addRequestHeader("Cookie", cookie);
            }
            if (mime != null && !mime.isEmpty()) {
                r.setMimeType(mime);
            }
            r.setTitle(name);
            r.setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED);
            r.setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS, name);
            ((DownloadManager) getSystemService(Context.DOWNLOAD_SERVICE)).enqueue(r);
            toast("İndiriliyor: " + name);
        } catch (Exception e) {
            toast("İndirilemedi: " + e.getMessage());
        }
    }

    // ───────────── arayuz <-> uygulama koprusu ─────────────

    private class Bridge {
        @JavascriptInterface
        public void game(final boolean on) {
            runOnUiThread(() -> setGame(on));
        }

        @JavascriptInterface
        public String version() {
            return versionName();
        }

        @JavascriptInterface
        public void changeServer() {
            runOnUiThread(() -> showSetup(null));
        }
    }

    /** Oyun modu: yatay kilit, sistem cubuklari gizli, goruntu centige kadar uzanir. */
    private void setGame(boolean on) {
        gameMode = on;
        setRequestedOrientation(on ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                : ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
        WindowInsetsController c = getWindow().getInsetsController();
        if (c != null) {
            if (on) {
                c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                c.hide(WindowInsets.Type.systemBars());
            } else {
                c.show(WindowInsets.Type.systemBars());
            }
        }
        root.requestApplyInsets();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && gameMode) {
            setGame(true);
        }
    }

    @Override
    public void onBackPressed() {
        if (setupView != null) {
            if (serverUrl != null && prefs.getString("url", null) != null && web != null
                    && web.getUrl() != null && !"about:blank".equals(web.getUrl())) {
                root.removeView(setupView);
                setupView = null;
                return;
            }
            moveTaskToBack(true);
        } else if (gameMode && web != null) {
            web.evaluateJavascript("typeof setGame==='function'&&setGame(false)", null);
        } else {
            moveTaskToBack(true);
        }
    }

    @Override
    protected void onPause() {
        super.onPause();
        if (web != null) {
            web.onPause();
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (web != null) {
            web.onResume();
        }
    }

    @Override
    protected void onDestroy() {
        if (web != null) {
            root.removeView(web);
            web.destroy();
            web = null;
        }
        super.onDestroy();
    }

    private void toast(final String s) {
        runOnUiThread(() -> Toast.makeText(MainActivity.this, s, Toast.LENGTH_LONG).show());
    }

    private String versionName() {
        try {
            return getPackageManager().getPackageInfo(getPackageName(), 0).versionName;
        } catch (Exception e) {
            return "0";
        }
    }

    // ───────────── otomatik guncelleme (GitHub Releases) ─────────────

    private static int[] parseVersion(String s) {
        int[] v = new int[3];
        if (s == null) {
            return v;
        }
        String[] p = s.trim().replaceFirst("^[vV]", "").split("\\.");
        for (int i = 0; i < 3 && i < p.length; i++) {
            try {
                v[i] = Integer.parseInt(p[i].replaceAll("[^0-9].*$", ""));
            } catch (Exception ignored) {
            }
        }
        return v;
    }

    private static boolean newer(String candidate, String current) {
        int[] a = parseVersion(candidate), b = parseVersion(current);
        for (int i = 0; i < 3; i++) {
            if (a[i] != b[i]) {
                return a[i] > b[i];
            }
        }
        return false;
    }

    private static HttpURLConnection open(String url) throws Exception {
        HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
        c.setConnectTimeout(8000);
        c.setReadTimeout(30000);
        c.setInstanceFollowRedirects(true);
        c.setRequestProperty("User-Agent", "uzaktan-kontrol-android");
        return c;
    }

    /** Her acilista GitHub'daki son surume bakar; yenisi varsa indirip kurulumu baslatir. */
    private void checkUpdate() {
        new Thread(() -> {
            try {
                HttpURLConnection c = open("https://api.github.com/repos/" + REPO + "/releases/latest");
                c.setRequestProperty("Accept", "application/vnd.github+json");
                if (c.getResponseCode() != 200) {
                    return;
                }
                ByteArrayOutputStream buf = new ByteArrayOutputStream();
                try (InputStream in = c.getInputStream()) {
                    byte[] b = new byte[8192];
                    int n;
                    while ((n = in.read(b)) > 0) {
                        buf.write(b, 0, n);
                    }
                }
                JSONObject rel = new JSONObject(buf.toString("UTF-8"));
                String tag = rel.optString("tag_name", "");
                if (!newer(tag, versionName())) {
                    return;
                }
                JSONArray assets = rel.optJSONArray("assets");
                String url = null;
                for (int i = 0; assets != null && i < assets.length(); i++) {
                    JSONObject a = assets.getJSONObject(i);
                    if (APK_ASSET.equals(a.optString("name"))) {
                        url = a.optString("browser_download_url", null);
                    }
                }
                if (url == null || !url.startsWith("https://github.com/" + REPO + "/")) {
                    return;
                }
                toast("Yeni sürüm " + tag + " indiriliyor…");
                install(url);
            } catch (Exception ignored) {
                // Internet yoksa ya da GitHub'a ulasilamiyorsa sessizce devam et.
            }
        }, "guncelleme").start();
    }

    /**
     * APK'yi sistemin paket yukleyicisine aktarir. Android, imzanin kurulu surumle ayni
     * oldugunu dogrular; farkli imzali bir dosya asla kurulmaz.
     */
    private void install(String url) throws Exception {
        PackageInstaller pi = getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams params =
                new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setAppPackageName(getPackageName());
        if (Build.VERSION.SDK_INT >= 31) {
            // Bu uygulama bir kez kendini guncelledikten sonra sonraki guncellemeler onaysiz kurulabilir.
            params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
        }
        int id = pi.createSession(params);
        PackageInstaller.Session session = pi.openSession(id);
        try {
            HttpURLConnection c = open(url);
            if (c.getResponseCode() != 200) {
                throw new Exception("HTTP " + c.getResponseCode());
            }
            long total = 0;
            try (InputStream in = c.getInputStream(); OutputStream out = session.openWrite("apk", 0, -1)) {
                byte[] b = new byte[65536];
                int n;
                while ((n = in.read(b)) > 0) {
                    out.write(b, 0, n);
                    total += n;
                }
                session.fsync(out);
            }
            if (total < 10000) {
                throw new Exception("dosya eksik");
            }
            Intent status = new Intent(this, MainActivity.class).setAction(ACTION_INSTALL);
            int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
            PendingIntent pending = PendingIntent.getActivity(this, id, status, flags);
            session.commit(pending.getIntentSender());
        } catch (Exception e) {
            session.abandon();
            throw e;
        } finally {
            session.close();
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handleInstallStatus(intent);
    }

    private void handleInstallStatus(Intent intent) {
        if (intent == null || !ACTION_INSTALL.equals(intent.getAction())) {
            return;
        }
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, Integer.MIN_VALUE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent confirm = intent.getParcelableExtra(Intent.EXTRA_INTENT);
            if (confirm != null) {
                try {
                    startActivity(confirm);
                } catch (Exception e) {
                    toast("Güncelleme onay penceresi açılamadı");
                }
            }
        } else if (status == PackageInstaller.STATUS_SUCCESS) {
            toast("Güncelleme kuruldu");
        } else if (status != Integer.MIN_VALUE) {
            String msg = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
            toast("Güncelleme kurulamadı" + (msg != null ? ": " + msg : ""));
        }
    }
}
