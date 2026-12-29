# pico Android

[功能与操作](../docs/android.md) · [版本发布](../docs/releasing.md)

`:android` 是 Gradle 应用模块，支持 Android 8.0 及以上的 arm64-v8a、x86_64 设备。从 0.1.30 起包名为 `io.pico.android`。以下命令均从仓库根目录运行。

## 构建

在 Linux x86_64 上准备 Android NDK r28c、Rust 和 Cargo。将 `ANDROID_NDK_HOME` 指向 NDK 根目录，并为同一套 Rust 工具链安装两个 Android 标准库。使用 rustup 时可以这样操作。

```sh
export ANDROID_NDK_HOME=/path/to/android-ndk-r28c
rustup target add aarch64-linux-android x86_64-linux-android
```

[Nix 环境](../tools/android/flake.nix) 提供 JDK、SDK、CMake、Ninja、Boost 头文件和其他构建工具。首次构建会下载锁定的 Cargo 依赖和 Rime 源码。Gradle 会自动编译所有应用原生库。

```sh
nix develop ./tools/android -c bash tools/build.sh --max-workers=2 :android:assembleRelease
```

工具链和依赖已在本地缓存时，可离线运行原有入口。

```sh
nix develop --offline ./tools/android -c bash tools/build.sh --offline --max-workers=2 assembleRelease
```

[构建脚本](../tools/build.sh) 使用根目录的 Gradle Wrapper 和 `.signing/`，从 `android/build/outputs/apk/release/` 读取签名包，验证签名后生成 `dist/pico-<版本>.apk` 和 `dist/latest.json`。构建不会上传文件。已安装应用的覆盖升级需要原签名，迁移开发环境时请保留完整的 `.signing/`。

在 [build.gradle.kts](build.gradle.kts) 中维护版本号、SDK 版本和依赖。GitHub 发布仓库名和各版本说明位于 [releases/android](../releases/android/)。APK、服务端和离线词典的日常构建互相独立。

## 代码入口

Java 源文件位于 [src/main/java/io/pico/android](src/main/java/io/pico/android/)。

| 改动内容 | 主要文件 |
| --- | --- |
| 服务器、标签和界面 | `MainActivity`、`Ui`、`Profiles` |
| 本机 Termux | `TermuxLauncher`、`TermuxSession`、`termux_pty.c` |
| SSH 握手、跳板和凭据 | `Ssh`、`NativePrompts`、`Profiles` |
| 持久化安装与会话发现 | `RelayInstaller`、`SessionDirectory`、`RelaySessions` |
| 共享尺寸、终端画面、图形 | `RelayViewport`、`TerminalView`、`Vt`、`KittyGraphics`、`GpuiGrid`、[GPUI 桥接](gpui/src/lib.rs) |
| 输入、震动、词典和模型 | `KeyboardView`、`KeyHaptics`、`CandidatePanel`、`RimeEngine`、`GrammarModel` |
| 文件传输和应用更新 | `Zmodem`、`TransferFiles`、`ReleaseSource`、`UpdatePanel` |

## 资源和原生库

Gradle 同时打包三处资源，并保持 APK 内的路径稳定。

| 源目录 | 内容 |
| --- | --- |
| [src/main/assets](src/main/assets/) | 万象拼音、Rime 和 SSH 依赖许可 |
| [shared/assets](../shared/assets/) | 共享字体、字体与 libghostty 许可 |
| [server/assets](../server/assets/) | `relay/` 下的 Linux 服务端、安装和探测脚本 |

[Gradle 原生任务](native.gradle.kts) 逐库跟踪源码、构建脚本和两种 ABI 的输出。Debug 和 Release 共用 `android/build/generated/jniLibs/<ABI>/`。只改 Java 时不会重新编译原生库。无需提交 `.so`。可以单独运行 `./gradlew :android:buildPicoNative`，也可以选择下表中的单项任务。

| Gradle 任务 | 产物 | 输入 |
| --- | --- | --- |
| `buildPicoCore` | `libpicocore.so` | 共享 Rust 核心与 JNI 协议适配 |
| `buildPicoGpui` | `libpico_gpui.so` | GPUI、字形栅格化和 Android 桥接 |
| `buildPicoVt` | `libpicovt.so` | 终端 JNI、共享头文件和仓库内 libghostty 静态库 |
| `buildPicoTermux` | `libpicotermux.so` | Termux PTY 桥接 |
| `buildPicoIme` | `libpicoime.so` | Rime 的 JNI 桥接 |
| `buildRime` | `librime.so` | 校验后的 [Rime 和 Octagram 源码](native/rime/README.md) |

Gradle 的 `--offline` 同时约束 Cargo 和 Rime 的下载。Rime 源码默认缓存到 `~/.cache/pico/rime-1.17.0/`，可用 `PICO_RIME_CACHE` 指定已有缓存。万象词典和可选语法模型独立维护。

本机终端通过 Termux 的 `RUN_COMMAND` 后台接口调用随 APK 签名的 `libpicotermux.so`。该文件是独立 PIE 可执行程序，保持 Gradle 的 `useLegacyPackaging` 开启以便在安装时解压到 `nativeLibraryDir`。它在 Termux 进程的用户身份下创建 PTY，双方通过一次性凭据校验后再传递终端数据，不需要在 Termux 安装额外的守护进程。

## 终端绘制

libghostty 维护终端状态。`TerminalView` 按显示帧合并刷新请求，把可见网格交给 `GpuiGrid`。Rust 桥接层使用仓库内的 GPUI Scene 排序和合批，Android 端通过 OpenGL ES 3 实例化绘制。终端主字体由 [pico-raster](../shared/pico-raster/) 使用 FreeType 栅格化。四种字重和样式与桌面端共用字体文件，按需加载并缓存。组合字符及系统字体由 Android 排版绘制。纯文本帧复用未变化的行，图片、拼音预编辑和尺寸变化触发完整重绘。终端只使用 GPUI。设备必须支持 OpenGL ES 3.0，初始化或绘制失败时显示错误。键盘和设置保持原生。

使用 [背景像素检查](tests/terminal_background.py) 分别验证普通终端、缩放预览和切换标签后恢复的画面。检查 GPU 耗时时要单独采集 SurfaceView 图层，Activity 的 FrameMetrics 不包含独立 GL 表面的绘制。

## 主机测试

测试代码位于 [tests](tests/)，由脚本临时编译，不进入 APK。准备支持 2024 edition 的 Rust 工具链、C 编译器、JDK 17 或更高版本、Python 3 和 `asyncssh`、`bcrypt`。SSH 和恢复测试使用 Gradle 缓存中的 `org.json`，也可用 `JSON_JAR` 指向本地 JAR。文件传输测试还需要 lrzsz 的 `rz` 和 `sz`。

```sh
cargo test --locked --manifest-path shared/pico-core/Cargo.toml --features ffi -j 2
bash tools/build-core.sh --host
python3 -B tools/test-mi-key-click.py
mkdir -p android/build/host
javac --release 17 -d android/build/host android/src/main/java/io/pico/android/KeyboardLayout.java android/tests/KeyboardLayoutTest.java
java -cp android/build/host io.pico.android.KeyboardLayoutTest
javac --release 17 -d android/build/host android/src/main/java/io/pico/android/{GitHubAssets,UpdateFeed}.java android/tests/{GitHubAssets,UpdateFeed}Test.java
java -cp android/build/host io.pico.android.GitHubAssetsTest
java -cp android/build/host io.pico.android.UpdateFeedTest
bash tools/check-ssh-deps.sh
javac --release 17 -d android/build/host android/src/main/java/io/pico/android/TermuxSession.java android/tests/TermuxSessionTest.java
java -cp android/build/host io.pico.android.TermuxSessionTest

python3 -B tools/test-ssh.py
python3 -B tools/test-recovery.py
bash tools/zmodem-test.sh
```

前两组 SSH 测试通过本机回环验证身份认证、主机指纹、跳板路由、PTY、共享恢复和预览。文件传输测试使用临时目录。三者均无需手机、模拟器或个人服务器。
