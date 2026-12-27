package dev.relay.ssh;

import java.io.IOException;
import java.net.URI;

public final class GitHubAssetsTest {
    private static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }
    private interface Request { void run() throws IOException; }
    private static void rejected(Request request) {
        try { request.run(); throw new AssertionError("unexpected redirect"); }
        catch (IOException expected) { }
    }

    public static void main(String[] args) throws Exception {
        String root = "https://github.com/test/pico/releases/";
        String base = root + "latest/download/";
        URI start = GitHubAssets.asset(base, "latest.json");
        URI tag = GitHubAssets.follow(start, "/test/pico/releases/download/android-v2/latest.json", 0);
        check(tag.toString().equals(root + "download/android-v2/latest.json"));
        check(GitHubAssets.asset(base, "RelaySSH-2.apk").equals(tag.resolve("RelaySSH-2.apk")));
        check(GitHubAssets.redirect(302) && GitHubAssets.redirect(307) && !GitHubAssets.redirect(304));
        String cdn = "https://release-assets.githubusercontent.com/github-production-release-asset/1?sig=x%2By";
        check(GitHubAssets.follow(tag, cdn, 1).toString().equals(cdn));
        rejected(() -> GitHubAssets.asset(base, "../model.json"));
        rejected(() -> GitHubAssets.follow(tag, cdn, 4));
        for (String bad : new String[]{null, "", "http://github.com/file", "//a.github.com/a",
                "https://github.com@evil.invalid", "https://github.com:123/a", "file:///etc",
                "https://github.com.evil.invalid/a", "https://user@github.com/a", "/bad uri"}) {
            rejected(() -> GitHubAssets.follow(start, bad, 1));
        }
        System.out.println("GitHub tag pinning and asset redirects OK");
    }
}
