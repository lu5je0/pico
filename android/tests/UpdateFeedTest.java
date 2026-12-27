package dev.relay.ssh;

import java.io.IOException;
import java.net.URI;

/** Host-only URI tests. No Android runtime, credentials or network required. */
public final class UpdateFeedTest {
    private static final String ROOT = "https://files.example:2345";
    private static final String APK = "RelaySSH-1.2.3.apk";
    private static final String MODEL = "wanxiang-lts-zh-hans-42.gram";

    private interface Request { void run() throws IOException; }
    private static void rejected(String label, Request request) {
        try { request.run(); throw new AssertionError("unexpectedly accepted " + label); }
        catch (IOException expected) { }
    }
    private static void equal(String expected, Object actual) {
        if (!expected.equals(String.valueOf(actual)))
            throw new AssertionError("expected " + expected + ", got " + actual);
    }

    private static void transfer(String address, String manifest, String directory) throws IOException {
        UpdateFeed feed = UpdateFeed.transfer(address);
        if (!feed.isTransfer()) throw new AssertionError("lost transfer policy");
        String file = manifest.equals("model.json") ? MODEL : APK;
        equal(directory, feed.directory());
        equal(directory + "latest.json", feed.asset("latest.json"));
        equal(directory + "model.json", feed.asset("model.json"));
        equal(directory + file, feed.asset(file));
        // A normalized value can be stored and read back without transformation.
        equal(directory, UpdateFeed.transfer(feed.directory()).directory());
    }

    private static void transferUrls() throws IOException {
        for (String manifest : new String[]{"latest.json", "model.json"}) {
            for (String path : new String[]{"/v/abc", "/v/abc/", "/d/abc", "/d/abc/",
                    "/v/abc/" + manifest, "/d/abc/" + manifest, "/b/abc.tar"}) {
                transfer("  " + ROOT + path + "\t", manifest, ROOT + "/d/abc/");
            }
            transfer("https://files.example", manifest, "https://files.example/");
            for (String path : new String[]{"", "/", "/" + manifest})
                transfer(ROOT + path, manifest, ROOT + "/");
            for (String path : new String[]{"/pico/android", "/pico/android/", "/pico/android/" + manifest})
                transfer(ROOT + path, manifest, ROOT + "/pico/android/");
        }
        transfer(ROOT + "/v/demo_2-x/builds/" + APK, "latest.json", ROOT + "/d/demo_2-x/builds/");
        transfer(ROOT + "/d/abc/" + MODEL, "model.json", ROOT + "/d/abc/");
        transfer("HTTPS://files.example:65535/a/", "model.json", "https://files.example:65535/a/");
        // GitHub's pin-to-tag transformation must not affect custom directories.
        transfer(ROOT + "/latest/download/", "latest.json", ROOT + "/latest/download/");
    }

    private static void invalidUrls() throws IOException {
        for (String address : new String[]{null, "", "  ", "http://files.example", "file:///tmp/a",
                "files.example/d/abc", "//files.example/d/abc", "pico/android/",
                "https:///pico", "https://user@files.example", "https://u:p@files.example/path",
                "https://files.example:0/a", "https://files.example:65536/a", "https://files.example:no/a",
                "https://files.example:/a", ROOT + "/v/", ROOT + "/d/", ROOT + "/b/abc",
                ROOT + "/pico//android", ROOT + "/unknown.json",
                ROOT + "/directory/" + "a".repeat(2048),
                ROOT + "/d/abc?query", ROOT + "/d/abc#part", ROOT + "/d/abc/latest.json?sig=x",
                ROOT + "/../abc/", ROOT + "/pico/../android/", ROOT + "/pico/./android/",
                ROOT + "/pico/%2e%2e/android", ROOT + "/pico%2Fandroid/", ROOT + "/pico/%61",
                ROOT + "/pico\\android/", ROOT + "/bad path/"}) {
            rejected(address, () -> UpdateFeed.transfer(address));
        }
        UpdateFeed feed = UpdateFeed.transfer(ROOT + "/pico/android/");
        for (String file : new String[]{null, "", ".", "..", "../latest.json", "a/b", "a\\b",
                "/other.apk", "https://other.invalid/a", "//other.invalid/a", "%2E%2E", "x%2Fy",
                "a.apk?query", "a.apk#fragment", "a\nb"}) {
            rejected(file, () -> feed.asset(file));
        }
        URI from = feed.asset("latest.json");
        for (String location : new String[]{"latest.json", "/pico/android/" + APK, ROOT + "/d/abc/",
                "https://other.invalid/", "https://github.com/test/pico/releases/"}) {
            rejected(location, () -> feed.follow(from, location, 0));
        }
    }

    private static void githubUrls() throws IOException {
        String root = "https://github.com/test/pico/releases/";
        UpdateFeed feed = UpdateFeed.github(root);
        if (feed.isTransfer()) throw new AssertionError("lost GitHub policy");
        equal(root + "download/wanxiang/model.json", feed.asset("model.json"));
        equal(root + "download/wanxiang/" + MODEL, feed.asset(MODEL));
        URI start = feed.asset("latest.json");
        equal(root + "latest/download/latest.json", start);
        equal(root + "download/android-v1.2.3/" + APK, feed.asset(APK));
        String path = "/test/pico/releases/download/android-v1.2.3/latest.json";
        equal("https://github.com" + path, feed.follow(start, path, 0));
        rejected("external redirect", () -> feed.follow(start, ROOT + "/d/abc/", 0));
        rejected("redirect loop", () -> feed.follow(start, path, 4));
        rejected("untrusted GitHub endpoint", () -> UpdateFeed.github(ROOT + "/").asset("latest.json"));
    }

    public static void main(String[] args) throws Exception {
        transferUrls();
        invalidUrls();
        githubUrls();
        System.out.println("UpdateFeed: transfer normalization, directory isolation and GitHub routing passed");
    }
}
