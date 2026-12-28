"""Offline JDK 17 test of the two optional MiHaptic providers and silent fallback."""
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "android/src/main/java/io/pico/android/MiKeyClick.java"

STUBS = {
    "HapticPlayer.java": """
package PROVIDER.os;
import io.pico.android.MiKeyClickTest;

public class HapticPlayer {
    static {
        if ("linkage".equals(System.getProperty("PROVIDER")))
            throw new UnsatisfiedLinkError("provider is installed without its native library");
    }
    public static boolean isAvailable() {
        MiKeyClickTest.record("PROVIDER", "probe");
        return !"offline".equals(System.getProperty("PROVIDER"));
    }
    public HapticPlayer(DynamicEffect effect) {
        MiKeyClickTest.record("PROVIDER", effect.ready ? "player" : "empty");
    }
    public void start() { MiKeyClickTest.record("PROVIDER", "start"); }
}
""",
    "DynamicEffect.java": """
package PROVIDER.os;
import io.pico.android.MiKeyClickTest;

public class DynamicEffect {
    public record Pulse(float intensity, float sharpness) {}
    boolean ready;
    public static DynamicEffect startCompose() {
        MiKeyClickTest.record("PROVIDER", "compose");
        return new DynamicEffect();
    }
    public static Pulse createTransient(float intensity, float sharpness) {
        MiKeyClickTest.record("PROVIDER", "pulse");
        return new Pulse(intensity, sharpness);
    }
    public void addPrimitive(float delay, Pulse pulse) {
        ready = delay == 0f && pulse.intensity() == .78f && pulse.sharpness() == 1f;
        MiKeyClickTest.record("PROVIDER", "add");
    }
}
""",
}

TEST = """
package io.pico.android;
import java.util.StringJoiner;

public class MiKeyClickTest {
    private static final StringJoiner events = new StringJoiner(" ");
    public static void record(String provider, String event) {
        events.add(provider + "." + event);
        if (event.equals(System.getProperty(provider)))
            throw new IllegalStateException("simulated firmware failure");
    }
    public static void main(String[] args) {
        MiKeyClick click = MiKeyClick.load(args[0], args[1]);
        switch (args[2]) {
            case "missing" -> { assert click == null; }
            case "failed" -> { assert click != null && !click.play(); }
            case "ok" -> { assert click != null && click.play() && click.play(); }
            default -> throw new AssertionError(args[2]);
        }
        // Check outside reflected calls. A provider exception is a supported fallback.
        assert events.toString().equals(args[3]) : events + " != " + args[3];
    }
}
"""


def calls(provider, sequence="probe compose pulse add player start start"):
    return " ".join(f"{provider}.{step}" for step in sequence.split())


def run(root):
    sources = [SOURCE, root / "MiKeyClickTest.java"]
    sources[1].write_text(TEST, encoding="utf-8")
    classes = root / "classes"
    for provider in ("miui", "android"):
        folder = root / "src" / provider
        folder.mkdir(parents=True)
        for name, code in STUBS.items():
            path = folder / name
            path.write_text(code.replace("PROVIDER", provider), encoding="utf-8")
            sources.append(path)
    subprocess.run(["javac", "--release", "17", "-encoding", "UTF-8", "-d", classes, *sources],
                   cwd=root, timeout=20, check=True)

    # Separate classpaths simulate firmware with neither, either or both SDKs.
    for provider in ("miui", "android"):
        (root / provider).mkdir()
        (classes / provider).rename(root / provider / provider)

    def check(outcome, events="", *, manufacturer="Xiaomi", brand="", miui="ok", android="ok"):
        path = [classes]
        props = []
        for provider, mode in (("miui", miui), ("android", android)):
            if mode:
                path.append(root / provider)
                props.append(f"-D{provider}={mode}")
        result = subprocess.run(["java", "-ea", *props, "-cp", os.pathsep.join(map(str, path)),
                                 "io.pico.android.MiKeyClickTest", manufacturer, brand, outcome, events],
                                cwd=root, timeout=10, capture_output=True, text=True)
        if result.returncode or result.stdout or result.stderr:
            raise AssertionError(f"{manufacturer}/{brand} {miui=} {android=}: "
                                 f"{result.stdout}{result.stderr}")

    check("missing", manufacturer="Other", brand="unrelated")
    check("missing", miui=None, android=None)
    check("ok", calls("miui"), manufacturer="xIaOmI")
    check("ok", calls("miui"), manufacturer="Redmi", android=None)
    check("ok", calls("android"), manufacturer="Other", brand="poco", miui=None)
    check("ok", "miui.probe " + calls("android"), miui="offline")
    check("ok", calls("android"), miui="linkage")
    check("ok", calls("miui", "probe compose pulse") + " " + calls("android"), miui="pulse")
    check("missing", "miui.probe android.probe", miui="probe", android="offline")
    check("failed", calls("miui", "probe compose pulse add player start"), miui="start")
    check("failed", calls("android", "probe compose pulse add player start"),
          miui=None, android="start")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pico-mi-click-") as temp:
        run(Path(temp))
    print("MiKeyClick: provider selection, transient parameters, reuse and silent fallback passed")
