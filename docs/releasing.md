# 构建和发布

下列命令从仓库根目录运行。桌面版的安装步骤见 [桌面说明](../desktop/README.md)。

## Android 构建与签名

项目沿用读书应用的 Gradle Wrapper 和 Nix Android 工具链。仓库已包含 JNI 库，在项目根目录执行以下命令即可构建、验证签名并生成 `dist/pico-<版本>.apk`。为兼容已安装客户端，更新目录沿用内容相同的 `RelaySSH-<版本>.apk` 和原包名 `dev.relay.ssh`。

```sh
nix develop ./tools/android -c bash tools/build.sh
```

**请将整个 `.signing/` 目录加密备份**，包括 `relay.jks` 和 `signing.properties`。首次构建会自动生成本项目独立签名。换机器构建升级包时，先恢复原签名目录。请勿将签名文件提交到仓库或与 APK 一起分发。

仅在修改原生层时需要 NDK r28c。设置 `ANDROID_NDK_HOME` 后，修改 JNI 桥接代码 `android/src/main/cpp/relay.c` 时运行 `bash tools/build-native.sh`，再重新打包。若要从源码重建 libghostty-vt 1.1.0，先运行 `bash third_party/ghostty/rebuild.sh`，它会下载并校验上游源码、依赖和 Zig 0.17.1。

修改中文输入桥接后运行 `bash tools/build-rime-jni.sh`，重建依赖见 [Rime 引擎](../android/native/rime/README.md) 和 [万象拼音](../android/native/wanxiang/README.md)。服务端也链接 libghostty-vt。单独重建 Linux 静态库可运行 `bash third_party/ghostty/rebuild.sh --linux-only`，无需 Android NDK。修改 `server/src/relay-server.c` 后用 Zig 0.17.1 执行 `bash tools/build-server.sh`，更新 APK 内的两个静态 Linux 程序。

## 发布静态更新

1. 递增 `android/build.gradle.kts` 中的 `versionCode` 和 `versionName`，在 `releases/android/notes/<versionName>.txt` 写中文更新说明。
2. 运行上面的签名构建命令，同时生成 `dist/latest.json`。运行 `python3 -B -m unittest discover -s tools -p 'test_*.py'` 检查清单和发布逻辑。
3. 确认 APK、说明和版本号无误。以下命令使用本机已登录的 `transfer`，将项目专属目录替换为本次发布的签名 APK 和清单，并回读校验。持有固定链接的人可以下载。构建命令本身不会上传。

```sh
nix develop ./tools/android -c python3 -B tools/publish.py
```

`releases/android/update-url.txt` 同时用于客户端和发布脚本。保持目录地址不变，已安装的客户端才能继续发现新版本。脚本拒绝降级或替换同个版本号下的 APK。

### 发布模型

使用 JDK 和项目签名文件执行以下命令，替换文件路径、版本号及署名说明。脚本仅将模型、签名清单和署名说明上传至 `releases/android/model-url.txt` 对应的模型目录，回读校验大小和摘要。每次修改模型时递增 `--code`。不要将签名文件和模型放入 assets。

```sh
python3 -B tools/publish_model.py --file /path/to/wanxiang-lts-zh-hans.gram --code 1 --version LTS-20261222 --notice /path/to/NOTICE.txt
```

## 验证范围

Android 16 模拟器已从带有更新入口的低版本测试构建，通过 transfer 和 Android 系统安装器升级到正式的 0.1.2，升级后保留原有的三条服务器配置。测试还覆盖了拒绝授权后重试、已是最新、清单格式错误、校验值不符、异包、异签和拒绝降级。正式版 0.1.1 中没有更新入口。

`bash tools/check-ssh-deps.sh` 校验 SSH 依赖。安装 Python 的 `asyncssh` 和 `bcrypt` 并准备 JDK 17 或更高版本后，运行 `python3 tools/test-ssh.py`。该测试用两个临时回环服务验证密码、带口令的 Ed25519 私钥、单跳、指纹不匹配拒绝、中文及控制键收发、PTY 调整和关闭，不访问个人服务器。

`python3 -B -m unittest discover -s tools -p 'test_*.py'` 覆盖发布、隔离安装、真实 PTY、会话恢复和 CLI。安装测试在临时 HOME 中模拟 systemctl，不会启动本机的用户服务。服务端测试还覆盖多端并发输入、慢端同步、旧版升级保护和跳板机密码自动转交。安装 OpenSSH 和 Python 的 `asyncssh` 后，可运行本机回环认证测试。准备好 trz、tsz、JDK 和 org.json 后可运行 `bash tools/trzsz-test.sh`。

Android 16 x86_64 模拟器已验证多标签、跳板、字体与安全区持久化、万象拼音、图片回放、单文件往返、菜单安装与取消、手动下载模型和应用强制停止后的会话恢复。截图使用临时测试服务，终端浏览器页面和传输测试中的旧名称是测试内容。这批 Android 验证使用模拟器，未覆盖 ARM 真机。
