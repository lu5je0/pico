# 构建和发布

下列命令从仓库根目录运行。桌面端的安装步骤见 [桌面说明](../desktop/README.md)。

## Android 构建与签名

先按 [Android 构建说明](../android/README.md#构建) 配置 NDK 和 Rust 目标，再从项目根目录执行以下命令，编译原生库、验证签名并生成 `dist/pico-<版本>.apk`。从 0.1.30 起包名为 `io.pico.android`。旧版用户请先使用 0.1.29 [导出并迁移](android.md#备份和迁移)。

```sh
nix develop ./tools/android -c bash tools/build.sh
```

**请将整个 `.signing/` 目录加密备份**，包括 `relay.jks` 和 `signing.properties`。首次构建会自动生成本项目独立签名。换机器构建升级包时，先恢复原签名目录。请勿将签名文件提交到仓库或与 APK 一起分发。

Gradle 直接使用本次构建生成的原生库。构建脚本在生成更新清单前会检查 APK 内的资源和两种架构的库，也可单独运行 `python3 -B tools/check-artifacts.py --apk dist/pico-<版本>.apk`。若要从源码重建 libghostty-vt 1.1.0，先运行 `bash third_party/ghostty/rebuild.sh`，它会下载并校验上游源码、依赖和 Zig 0.17.1。

中文输入依赖见 [Rime 引擎](../android/native/rime/README.md) 和 [万象拼音](../android/native/wanxiang/README.md)。服务端也链接 libghostty-vt。单独重建 Linux 静态库可运行 `bash third_party/ghostty/rebuild.sh --linux-only`，无需 Android NDK。修改 `server/src/pico-server.c` 后用 Zig 0.17.1 执行 `bash tools/build-server.sh`，更新 APK 内的两个静态 Linux 程序。

## 发布 Android APK

1. 递增 `android/build.gradle.kts` 中的 `versionCode` 和 `versionName`，在 `releases/android/notes/<versionName>.txt` 写中文更新说明。
2. 运行上面的签名构建命令，同时生成 `dist/latest.json`。运行 `python3 -B -m unittest discover -s tools -p 'test_*.py'` 检查清单和发布逻辑。
3. 默认只更新 transfer 的签名 APK 和 `pico.json`。发布时将本地清单映射为这个文件名。未配置或校验失败时停止，不会改发 GitHub。

```sh
nix develop ./tools/android -c python3 -B tools/publish.py
```

### 配置 transfer 固定目录

在 `$XDG_STATE_HOME/pico/publish/`（默认 `~/.local/state/pico/publish/`）放置仅本人可读写的 `transfer-url.txt`，其中只写一行固定目录的 HTTPS 地址。在同级 `model/` 目录放与线上完全一致的已签名 `model.json`、对应的模型和署名文件。地址、认证信息和模型均保留在仓库外。

发布脚本使用本机已配置的 `transfer` 命令。固定目录只保留最新签名 APK、`pico.json` 和模型相关文件。首次迁移时校验并移除旧包名的 0.1.29 导出包和 `latest.json`，回读成功前保留完整的本地快照。由于 transfer 按目录更新，脚本会校验原有文件和证书，原样保留模型、模型清单和说明，更新后逐一回读比对。失败时先检查目录现状，再用同一份构建重试。

### 单独发布到 GitHub Releases

仅在明确要求发布 GitHub 时，确认 [repository.txt](../releases/android/repository.txt) 指向目标仓库，代码已经推送，使用已登录的 `gh` 和以下命令。此命令不更新 transfer。

```sh
nix develop ./tools/android -c python3 -B tools/publish.py --github
```

首次创建时使用 `--github --create`。发布脚本只上传签名 APK 和 `latest.json`，用 `android-v<versionName>` 作为标签。GitHub 更新源从最新正式版获取清单，按版本标签下载 APK。发布模型和桌面包时务必指定 `--latest=false`，保留这个入口。两个渠道均拒绝降级和同一版本的不同安装包。Android 无法跨签名覆盖安装。

## 单独发布万象模型

用 JDK 和原项目签名生成模型清单。模型独立发布在 `wanxiang` 标签，首次使用 `--create`，后续省略该参数。发布时保留来源与署名说明，每次修改模型时递增 `--code`。不要把模型和签名文件放进 assets。

```sh
python3 -B tools/publish_model.py --file /path/to/wanxiang-lts-zh-hans.gram --code 1 --version LTS-20261222 --notice /path/to/NOTICE.txt
```

## 验证范围

Android 16 模拟器已从带有更新入口的低版本测试构建，通过 Android 系统安装器升级到正式的 0.1.2，升级后保留原有的三条服务器配置。测试还覆盖了拒绝授权后重试、已是最新、清单格式错误、校验值不符、异包、异签和拒绝降级。正式版 0.1.1 中没有更新入口。

`bash tools/check-ssh-deps.sh` 校验 SSH 依赖。安装 Python 的 `asyncssh` 和 `bcrypt` 并准备 JDK 17 或更高版本及 `org.json`（自动查找 Gradle 缓存，也可用 `JSON_JAR` 指定本地 JAR 路径）后，运行 `python3 tools/test-ssh.py`。该测试用两个临时回环服务验证密码、带口令的 Ed25519 私钥、单跳、指纹不匹配拒绝、中文及控制键收发、PTY 调整和关闭，不访问个人服务器。

`python3 -B -m unittest discover -s tools -p 'test_*.py'` 覆盖发布、隔离安装、真实 PTY、会话恢复和 CLI。安装测试在临时 HOME 中模拟 systemctl，不会启动本机的用户服务。服务端测试还覆盖多端并发输入、慢端同步、旧版升级保护和跳板机密码自动转交。安装 OpenSSH 和 Python 的 `asyncssh` 后，可运行本机回环认证测试。准备好 lrzsz 和 JDK 后可运行 `bash tools/zmodem-test.sh`。

Android 16 x86_64 模拟器已验证多标签、跳板、字体与安全区持久化、万象拼音、图片回放、单文件往返、菜单安装与取消、手动下载模型和应用强制停止后的会话恢复。截图使用临时测试服务，终端浏览器页面和传输测试中的旧名称是测试内容。这批 Android 验证使用模拟器，未覆盖 ARM 真机。
