package dev.relay.ssh;

import java.io.IOException;
import java.net.URI;
import java.net.URISyntaxException;

/** Follow GitHub's release tag and signed asset links, never an arbitrary URL from a manifest. */
final class GitHubAssets {
    private GitHubAssets() {}

    static URI asset(String base, String name) throws IOException {
        if (!name.matches("[A-Za-z0-9][A-Za-z0-9._-]{0,127}") || !base.endsWith("/"))
            throw new IOException("无效的更新文件名");
        // Pin the APK to the exact tag even when another release lands after check().
        if (name.startsWith("RelaySSH-") && name.endsWith(".apk")) {
            String version = name.substring("RelaySSH-".length(), name.length() - 4);
            base = base.replace("/latest/download/", "/download/android-v" + version + "/");
        }
        URI uri = parse(base + name);
        if (!"github.com".equals(uri.getHost()) || uri.getRawQuery() != null)
            throw new IOException("无效的发布地址");
        return checked(uri);
    }

    static boolean redirect(int status) {
        return status == 301 || status == 302 || status == 303 || status == 307 || status == 308;
    }

    static URI follow(URI from, String location, int hop) throws IOException {
        if (hop >= 4 || location == null || location.isEmpty())
            throw new IOException("更新地址重定向异常");
        return checked(from.resolve(parse(location)));
    }

    private static URI parse(String value) throws IOException {
        try { return new URI(value); }
        catch (URISyntaxException e) { throw new IOException("无效的更新地址"); }
    }

    private static URI checked(URI uri) throws IOException {
        String host = uri.getHost();
        if (!"https".equals(uri.getScheme()) || uri.getRawUserInfo() != null ||
                uri.getRawFragment() != null || uri.getPort() != -1 && uri.getPort() != 443 ||
                !("github.com".equals(host) || "release-assets.githubusercontent.com".equals(host) ||
                  "objects.githubusercontent.com".equals(host) || "github-releases.githubusercontent.com".equals(host)))
            throw new IOException("更新地址不受信任");
        return uri;
    }
}
