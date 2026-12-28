package io.pico.android;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.os.Build;
import android.os.SystemClock;

import org.json.JSONException;
import org.json.JSONObject;
import org.json.JSONTokener;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.SocketTimeoutException;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Arrays;
import java.util.HashSet;
import java.util.Locale;
import java.util.concurrent.CompletableFuture;
import java.util.function.IntConsumer;

import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLException;

/** One update attempt. Only the fixed HTTPS directory supplies files. */
final class ReleaseSource {
    private static final int MAX_MANIFEST = 64 * 1024;
    private static final long MAX_APK = 128L * 1024 * 1024;
    private final Context context;
    private final UpdateFeed feed;
    private volatile HttpsURLConnection active;
    private volatile boolean cancelled;

    ReleaseSource(Context ctx, UpdateFeed feed) {
        context = ctx.getApplicationContext();
        this.feed = feed;
    }

    static final class Release {
        final int code;
        final String name, notes, filename, sha256;
        final long size;

        private Release(JSONObject data, String packageName) throws JSONException {
            if (!packageName.equals(data.get("package_name"))) throw new JSONException("package_name");
            code = (int) number(data, "version_code", Integer.MAX_VALUE);
            size = number(data, "size", MAX_APK);
            name = string(data, "version_name");
            filename = string(data, "filename");
            sha256 = string(data, "sha256").toLowerCase(Locale.ROOT);
            notes = data.has("notes") ? string(data, "notes").trim() : "";
            if (!name.matches("[A-Za-z0-9][A-Za-z0-9._-]{0,79}") ||
                    !filename.equals("pico-" + name + ".apk") ||
                    !sha256.matches("[0-9a-f]{64}") || notes.length() > 10000)
                throw new JSONException("release");
        }

        private static String string(JSONObject data, String key) throws JSONException {
            Object value = data.get(key);
            if (!(value instanceof String)) throw new JSONException(key);
            return (String) value;
        }

        private static long number(JSONObject data, String key, long max) throws JSONException {
            Object value = data.get(key);
            if (!(value instanceof Integer || value instanceof Long)) throw new JSONException(key);
            long n = ((Number) value).longValue();
            if (n <= 0 || n > max) throw new JSONException(key);
            return n;
        }
    }

    Release check() throws IOException {
        ByteArrayOutputStream body = new ByteArrayOutputStream();
        fetch(feed.isTransfer()?"pico.json":"latest.json", body, 0, null);
        ensureActive();
        try {
            JSONTokener json = new JSONTokener(body.toString(StandardCharsets.UTF_8.name()));
            Object value = json.nextValue();
            if (!(value instanceof JSONObject) || json.nextClean() != 0) throw new JSONException("manifest");
            return new Release((JSONObject) value, context.getPackageName());
        } catch (JSONException e) {
            throw new IOException("更新清单不正确，请稍后重试", e);
        }
    }

    File download(Release release, IntConsumer percent) throws IOException {
        ensureActive();
        if (release.code <= BuildConfig.VERSION_CODE) throw new IOException("当前已是最新版本");
        File directory = new File(context.getCacheDir(), "updates");
        if (!directory.isDirectory() && !directory.mkdirs() && !directory.isDirectory())
            throw new IOException("无法创建更新缓存目录");
        File partial;
        try {
            partial = File.createTempFile("relay-" + release.code + "-", ".part", directory);
        } catch (IOException e) {
            throw new IOException("无法创建安装包文件，请检查可用存储空间", e);
        }
        File apk = new File(directory, partial.getName().replace(".part", ".apk"));
        boolean ready = false;
        try {
            try (FileOutputStream out = new FileOutputStream(partial)) {
                fetch(release.filename, out, release.size, percent);
                out.getFD().sync();
            } catch (Failure e) {
                throw e;
            } catch (IOException e) {
                throw new IOException("无法写入安装包，请检查可用存储空间", e);
            }
            ensureActive();
            if (!partial.renameTo(apk)) throw new IOException("无法保存安装包");
            verify(context, apk, release);
            ensureActive();
            ready = true;
            return apk;
        } finally {
            partial.delete();
            if (!ready) apk.delete();
        }
    }

    void cancel() {
        cancelled = true;
        HttpsURLConnection connection = active;
        // Some network stacks block in disconnect(). The download worker owns file cleanup.
        if (connection != null) CompletableFuture.runAsync(connection::disconnect);
    }

    private static final class Failure extends IOException {
        Failure(String message) { super(message); }
        Failure(String message, Throwable cause) { super(message, cause); }
    }

    void ensureActive() throws IOException {
        if (cancelled || Thread.currentThread().isInterrupted()) throw new Failure("已取消更新");
    }

    private HttpsURLConnection open(URI address) throws IOException {
        HttpsURLConnection c = (HttpsURLConnection) address.toURL().openConnection();
        c.setConnectTimeout(15000);
        c.setReadTimeout(30000);
        c.setInstanceFollowRedirects(false);
        c.setUseCaches(false);
        c.setRequestProperty("Cache-Control", "no-cache, no-store");
        c.setRequestProperty("Accept-Encoding", "identity");
        return c;
    }

    void fetch(String filename, OutputStream out, long expected, IntConsumer percent) throws IOException {
        ensureActive();
        boolean manifest = expected == 0;
        long limit = manifest ? MAX_MANIFEST : expected;
        long deadline = SystemClock.elapsedRealtime() + (manifest ? 45000 : expected > MAX_APK ? 2700000 : 600000);
        HttpsURLConnection connection = null;
        try {
            URI uri = feed.asset(filename);
            // A cached GitHub "latest" redirect can outlive a new release.
            if (manifest && !feed.isTransfer())
                uri = URI.create(uri.toASCIIString() + "?check=" + System.currentTimeMillis() / 60000);
            int status;
            for (int hop = 0; ; hop++) {
                ensureActive();
                active = connection = open(uri);
                ensureActive();
                status = connection.getResponseCode();
                // Legacy transfer bundles use one fixed grammar filename.
                // Retry only a missing model, before writing any bytes.
                if (status == 404 && hop == 0 && feed.isTransfer()
                        && filename.startsWith("wanxiang-lts-zh-hans-") && filename.endsWith(".gram")) {
                    uri = feed.asset(GrammarModel.NAME);
                } else if (GitHubAssets.redirect(status)) {
                    uri = feed.follow(uri, connection.getHeaderField("Location"), hop);
                } else break;
                connection.disconnect();
                active = connection = null;
            }
            if (status != 200) throw new Failure("获取更新失败（HTTP " + status + "）");
            long length = connection.getContentLengthLong();
            if (length > limit || !manifest && length >= 0 && length != expected)
                throw new Failure(manifest ? "更新清单过大" : "文件大小不匹配，请重新检查更新");
            try (InputStream in = connection.getInputStream()) {
                byte[] buffer = new byte[manifest ? 8192 : 65536];
                long total = 0;
                int reported = -1;
                for (;;) {
                    ensureActive();
                    int n = in.read(buffer);
                    if (SystemClock.elapsedRealtime() > deadline) throw new SocketTimeoutException();
                    if (n < 0) break;
                    total += n;
                    if (total > limit) throw new Failure(manifest ? "更新清单过大" : "文件大小不匹配");
                    try { out.write(buffer, 0, n); }
                    catch (IOException e) { throw new Failure("写入文件失败，请检查可用存储空间", e); }
                    if (percent != null) {
                        int progress = (int) (100 * total / expected);
                        if (progress != reported) percent.accept(progress);
                        reported = progress;
                    }
                }
                if (!manifest && total != expected) throw new Failure("文件未下载完整，请重试");
            }
        } catch (Failure e) {
            throw e;
        } catch (SocketTimeoutException e) {
            throw new Failure("获取更新超时，请重试", e);
        } catch (SSLException e) {
            throw new Failure("更新站点的安全连接失败", e);
        } catch (IOException e) {
            ensureActive();
            throw new Failure("无法获取更新，请检查网络后重试", e);
        } finally {
            active = null;
            if (connection != null) connection.disconnect();
        }
    }

    private static String digest(File file) throws IOException {
        try (InputStream in = new FileInputStream(file)) {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] buffer = new byte[65536];
            for (int n; (n = in.read(buffer)) >= 0;) digest.update(buffer, 0, n);
            StringBuilder hex = new StringBuilder(64);
            for (byte b : digest.digest()) hex.append(String.format(Locale.ROOT, "%02x", b & 255));
            return hex.toString();
        } catch (IOException | NoSuchAlgorithmException e) {
            throw new IOException("无法读取安装包，请重新下载", e);
        }
    }

    @SuppressWarnings("deprecation")
    private static long code(PackageInfo info) {
        return Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : info.versionCode;
    }

    @SuppressWarnings("deprecation")
    static Signature[] signers(PackageInfo info) {
        if (Build.VERSION.SDK_INT < 28) return info.signatures;
        return info.signingInfo == null ? null : info.signingInfo.getApkContentsSigners();
    }

    /** Run on a worker thread, including when returning from the installation permission screen. */
    @SuppressWarnings("deprecation")
    static void verify(Context ctx, File file, Release release) throws IOException {
        if (!file.isFile()) throw new IOException("安装包已被清理，请重新下载");
        if (file.length() != release.size || !digest(file).equals(release.sha256))
            throw new IOException("安装包内容与更新清单不符，请重新下载");
        PackageManager pm = ctx.getPackageManager();
        int flags = Build.VERSION.SDK_INT >= 28 ?
                PackageManager.GET_SIGNING_CERTIFICATES : PackageManager.GET_SIGNATURES;
        try {
            PackageInfo apk = pm.getPackageArchiveInfo(file.getAbsolutePath(), flags);
            PackageInfo installed = pm.getPackageInfo(ctx.getPackageName(), flags);
            if (apk == null || !ctx.getPackageName().equals(apk.packageName))
                throw new IOException("安装包不属于 "+ctx.getString(R.string.app_name));
            if (code(apk) != release.code || !release.name.equals(apk.versionName))
                throw new IOException("安装包版本与更新清单不符");
            if (code(apk) <= code(installed)) throw new IOException("只能安装更高版本");
            Signature[] incoming = signers(apk), current = signers(installed);
            if (incoming == null || current == null || current.length == 0 ||
                    !new HashSet<>(Arrays.asList(incoming)).equals(new HashSet<>(Arrays.asList(current))))
                throw new IOException("安装包签名与当前应用不一致，已阻止安装");
        } catch (PackageManager.NameNotFoundException | RuntimeException e) {
            throw new IOException("无法验证安装包，请重新下载", e);
        }
    }
}
