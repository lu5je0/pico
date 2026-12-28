package io.pico.android;

import java.io.IOException;
import java.net.URI;
import java.net.URISyntaxException;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** One immutable download directory per source. Remote JSON cannot select a host. */
final class UpdateFeed {
    private static final Pattern FILE = Pattern.compile("[A-Za-z0-9][A-Za-z0-9._-]{0,127}");
    private static final Pattern BUNDLE = Pattern.compile("/(v|d)/([A-Za-z0-9_-]+)(/.*)?");
    private static final Pattern ARCHIVE = Pattern.compile("/b/([A-Za-z0-9_-]+)\\.tar");
    private final String base;
    private final boolean transfer;

    private UpdateFeed(String base, boolean transfer) {
        this.base = base;
        this.transfer = transfer;
    }

    static UpdateFeed github(String base) {
        return new UpdateFeed(base, false);
    }

    static UpdateFeed transfer(String address) throws IOException {
        if (address == null || address.length() > 2048)
            throw new IOException("更新地址无效");
        URI uri;
        try { uri = new URI(address.trim()); }
        catch (URISyntaxException e) { throw new IOException("请输入有效的 HTTPS 地址"); }
        String authority = uri.getRawAuthority();
        if (!"https".equalsIgnoreCase(uri.getScheme()) || uri.getHost() == null ||
                authority == null || authority.endsWith(":") || uri.getPort() == 0 || uri.getPort() > 65535 ||
                uri.getRawUserInfo() != null || uri.getRawQuery() != null || uri.getRawFragment() != null)
            throw new IOException("请使用不含账号、参数或片段的 HTTPS 地址");
        String path = uri.getRawPath();
        if (path == null || !path.matches("[A-Za-z0-9._~/-]*") || path.contains("//") ||
                !uri.normalize().getRawPath().equals(path))
            throw new IOException("更新目录包含无效路径");
        for (String part : path.split("/"))
            if (part.equals(".") || part.equals("..")) throw new IOException("目录不可包含相对路径");

        Matcher bundle = BUNDLE.matcher(path);
        Matcher archive = ARCHIVE.matcher(path);
        if (archive.matches()) {
            path = "/d/" + archive.group(1) + "/";
        } else if (bundle.matches()) {
            path = "/d/" + bundle.group(2) + (bundle.group(3) == null ? "/" : bundle.group(3));
        } else if (path.matches("/[vdb](/.*)?")) {
            throw new IOException("请粘贴完整的 transfer 目录链接");
        }
        if (path.endsWith("/pico.json") || path.endsWith("/latest.json") || path.endsWith("/model.json") ||
                path.endsWith(".apk") || path.endsWith(".gram")) {
            path = path.substring(0, path.lastIndexOf('/') + 1);
        } else if (path.endsWith(".json")) {
            throw new IOException("请输入更新目录或清单链接");
        }
        if (!path.endsWith("/")) path += "/";
        return new UpdateFeed("https://" + authority + path, true);
    }

    String directory() { return base; }
    boolean isTransfer() { return transfer; }

    URI asset(String filename) throws IOException {
        if (filename == null || !FILE.matcher(filename).matches()) throw new IOException("无效的更新文件名");
        if (transfer) return URI.create(base + filename);
        boolean model = filename.equals("model.json") || filename.endsWith(".gram");
        return GitHubAssets.asset(base + (model ? "download/wanxiang/" : "latest/download/"), filename);
    }

    URI follow(URI from, String location, int hop) throws IOException {
        if (transfer) throw new IOException("请使用 transfer 文件直链");
        return GitHubAssets.follow(from, location, hop);
    }
}
