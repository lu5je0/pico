// One Gradle task per library. Cargo and CMake own the compilation; Gradle
// tracks both ABI outputs and the inputs specific to each library.
val abis = listOf("arm64-v8a", "x86_64")
val generated = layout.buildDirectory.dir("generated/jniLibs")
val offline = gradle.startParameter.isOffline
val ndk = System.getenv("ANDROID_NDK_HOME") ?: System.getenv("ANDROID_NDK_ROOT")
    ?: "${System.getenv("ANDROID_HOME") ?: System.getProperty("user.home") + "/Android/Sdk"}/ndk/28.2.13676358"

fun nativeLibrary(name: String, library: String, command: List<String>, vararg sources: String) =
    tasks.register<Exec>(name) {
        group = "build"
        workingDir(rootDir)
        environment("ANDROID_NDK_HOME", ndk)
        inputs.property("ndkPath", ndk)
        inputs.file(file("$ndk/source.properties"))
        inputs.file("native.gradle.kts")
        inputs.files(sources.map { rootProject.file(it) })
        outputs.files(abis.map { abi -> generated.map { it.file("$abi/lib$library.so") } })
        if (offline) environment("CARGO_NET_OFFLINE", "true")
        commandLine(command)
    }

fun shellLibrary(name: String, library: String, script: String, vararg sources: String) =
    nativeLibrary(name, library, listOf("bash", script), script, *sources)

val rime = nativeLibrary("buildRime", "rime",
    listOf("python3", "android/native/rime/rebuild.py", "-j", System.getenv("CARGO_BUILD_JOBS") ?: "3") +
        (if (offline) listOf("--offline") else emptyList()),
    "android/native/rime/rebuild.py", "android/native/rime/CMakeLists.txt",
    "android/native/rime/exports.map", "android/native/rime/include")
rime.configure {
    inputs.property("boost", System.getenv("BOOST_HEADERS") ?: "")
}

val cpp = "android/src/main/cpp"
val terminal = shellLibrary("buildPicoVt", "picovt", "tools/build-native.sh",
    "android/native/build-jni.sh", "$cpp/relay.c", "$cpp/graphics.inc", "$cpp/clipboard.inc",
    "shared/clipboard.h", "shared/multiple_cursors.h", "third_party/ghostty/include",
    "shared/kitty_image.h", "shared/image_pixels.h", "shared/terminal_cells.h",
    "shared/terminal_metadata.h",
    *abis.map { "third_party/ghostty/$it/libghostty-vt.a" }.toTypedArray())
val ime = shellLibrary("buildPicoIme", "picoime", "tools/build-rime-jni.sh",
    "android/native/build-jni.sh", "$cpp/rime_bridge.c", "android/native/rime/include")
val termux = shellLibrary("buildPicoTermux", "picotermux", "tools/build-termux.sh", "$cpp/termux_pty.c")
val core = shellLibrary("buildPicoCore", "picocore", "tools/build-core.sh",
    "$cpp/pico_core.c", "$cpp/core_sessions.inc", "$cpp/core_viewport.inc", "$cpp/core_zmodem.inc", "$cpp/core_paste.inc",
    "shared/pico-core/Cargo.toml", "shared/pico-core/Cargo.lock", "shared/pico-core/src")
val gpui = shellLibrary("buildPicoGpui", "pico_gpui", "tools/build-gpui.sh",
    "android/gpui/Cargo.toml", "android/gpui/Cargo.lock", "android/gpui/src",
    "shared/pico-raster/Cargo.toml", "shared/pico-raster/src", "shared/assets",
    "third_party/gpui/Cargo.toml", "third_party/gpui/build.rs", "third_party/gpui/src",
    "third_party/gpui/resources")

val rustVersion = providers.exec {
    commandLine(System.getenv("RUSTC") ?: "rustc", "-vV")
}.standardOutput.asText
for (task in listOf(core, gpui)) task.configure {
    inputs.property("rustVersion", rustVersion)
    for (key in listOf("RUSTFLAGS", "RUSTC", "RUSTC_WRAPPER", "RUSTUP_TOOLCHAIN",
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER")) {
        inputs.property(key, System.getenv(key) ?: "")
    }
}

val nativeLibraries = tasks.register("buildPicoNative") {
    group = "build"
    dependsOn(rime, core, gpui, terminal, ime, termux)
}
tasks.named("preBuild") { dependsOn(nativeLibraries) }
