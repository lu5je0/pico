# PawSSH

Android 8.0 及以上的原生 SSH 客户端，支持 arm64-v8a 和 x86_64。每个标签页有独立的 SSH 会话和 libghostty-vt 终端。界面用 Android View 和 Canvas 绘制，内置不连字的 JetBrainsMonoNL Nerd Font Mono，采用 Kitty 的 Gruvbox 配色。

![多标签、跳板持久会话和万象拼音](screenshots/preview.png)

[服务器列表](screenshots/servers.png) · [持久化详情](screenshots/session.png) · [普通 SSH](screenshots/ordinary-session.png) · [安全区](screenshots/safe-area.png) · [Kitty 图片](screenshots/kitty.png) · [终端浏览器](screenshots/terminal-browser.png) · [传输文件](screenshots/transfer.png)

## 连接与切换

1. 在「服务器」点 **＋**，填写地址、用户名和端口，选择密码或 SSH 私钥，再点「保存并连接」。首次连接请核对主机指纹，已记录的指纹发生变化时会阻止连接。
2. 密码登录默认在连接成功后自动加密保存密码，加密密钥由 Android Keystore 管理。临时登录可以取消勾选。保存私钥和口令需要单独勾选。之后点服务器名称即可连接。服务器右侧菜单可以清除已保存的凭据。
3. 需要访问内网时，先保存一台直连服务器，再在目标服务器的「跳板机」中选择它。当前支持单跳。普通 SSH 由手机验证两台主机的指纹，持久跳板连接的目标指纹由跳板机上的 OpenSSH 验证。
4. 服务器右侧的「复制服务器」会新建可编辑的副本，保留地址、用户名、端口、认证方式和跳板机。副本独立保存密码或私钥，首次使用时需要登录。「复制地址」会把用户名和主机地址复制到剪贴板。
5. 所有连接共用顶部的一排标签。点标签切换会话，左右滑动查看更多标签。点 **＋** 可为同一服务器再开一个会话。长按标签时第一项可关闭该标签页，其他连接不受影响。

## 持久化

「持久化」按服务器单独保存，默认开启。可在服务器右侧的 ⋮ 或会话的「连接详情」中即时切换，也可以在编辑服务器时设置。关闭后新连接使用普通 SSH，不会停掉远端服务。开启后新连接优先使用已有的持久化服务。开关不会中断已有连接，恢复原来的持久化标签页仍会使用其原会话。

普通点击、重连和恢复不会上传程序。用旧版保存的跳板连接会默认检查跳板机上的服务，后续可独立关闭目标服务器的「持久化」。没有可用服务时，新标签页使用普通 SSH。恢复旧标签页时会保留原来的会话 ID，不会把恢复失败的会话替换为其他 Shell。

**点服务器一行右侧的 ⋮ → 安装持久化服务。** 已打开普通 SSH 标签页时，也可以在终端右上角的 ⋮ 中选择同一项。核对安装主机后点「安装并连接」。确认安装时会开启此服务器的持久化。PawSSH 通过已验证的 SSH 通道上传 APK 自带的 C 程序和服务文件，启用用户服务，在新标签页打开持久会话。原标签页保留。实心绿点表示持久会话已连接，空心圆表示有待恢复的会话，普通 SSH 不带标志。

- 直连时，服务运行在目标机。通过跳板机连接时，探测、安装、恢复和结束都在跳板机完成，多台内网主机共用跳板机上的服务。内网目标不需要安装持久化服务。
- 承载服务的主机需要 Linux x86_64 或 aarch64、systemd 用户管理器和常用命令行工具。跳板机还需在服务的 PATH 中提供 OpenSSH 客户端。它从持久终端发起内层 SSH，使用跳板机上的密钥或交互式密码登录。首次连接需在终端核对目标指纹。手机不会把保存的目标密码或私钥发送给跳板机。需要手机密钥时，关闭该服务器的「持久化」即可走普通 SSH 转发。
- 升级前旧版在内网目标机上创建的会话不会自动迁移到跳板机。可在原目标机用 `relay-server list` 查看。1.1.0 服务仅支持直连，1.2.0 增加跳板托管，1.2.1 支持彩色回放和光标恢复。在「连接详情」中可以查看使用的跳板机、托管状态或使用普通 SSH 的原因。

| 用途 | 用户目录或命令 |
| --- | --- |
| 可执行程序 | `~/.local/bin/relay-server` |
| systemd 用户服务 | `${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/relay-ssh.service` |
| 运行时套接字 | `$XDG_RUNTIME_DIR/relay-ssh/server.sock` |
| 日志 | `journalctl --user -u relay-ssh.service` |

路径遵循 [XDG Base Directory](https://specifications.freedesktop.org/basedir-spec/latest/) 和 [systemd 用户单元搜索路径](https://man7.org/linux/man-pages/man5/systemd.unit.5.html)。SSH 未提供运行目录时会检查 `/run/user/<uid>`。程序只用当前用户的 Unix 套接字，目录权限 0700，套接字权限 0600。安装器只在确认服务空闲时重启旧版本。如果收到「旧服务仍在运行」提示，请先保存工作，在服务所在主机用 `relay-server list` 查看全部会话。结束所有会话后再点安装，单纯断开连接仍会保留远端会话。

- 长按标签，选「关闭当前标签页 → 只断开」，稍后点首页卡片恢复。选「结束会话」会关闭远端 Shell。手机重启应用后按 Tab 恢复，恢复失败时不会悄悄切到另一个 Shell。
- 每个用户最多 24 个会话，每个会话同时允许一个客户端。手机只保存服务器引用和会话 ID。服务端使用 libghostty-vt 在内存中跟踪当前终端屏幕。重连时发送约 32 KiB 以内的彩色回放，恢复光标位置、形状、显隐和当前活动屏幕。会过滤剪贴板命令、文件传输和图片数据。超长输出或超大屏幕可能只保留部分内容。旧服务已丢弃的颜色无法追溯恢复。见[重连前后和继续输入的截图](screenshots/replay.png)。
- 会话依赖用户服务存活。主机重启、服务退出或用户管理器停止都会结束会话。部分主机在最后一次登出后会停止用户管理器，可用 `loginctl show-user "$USER" -p Linger` 查看配置。如有需要并获主机许可，可自行执行 [`loginctl enable-linger`](https://man7.org/linux/man-pages/man1/loginctl.1.html)。客户端不会修改这一主机策略。

### 在服务器上管理会话

```sh
relay-server list             # 或 ls，显示 ID、PID、连接状态、行数和列数
relay-server stop 47cdc19f    # 示例，换成 list 输出的 ID
relay-server stop --all       # 结束所有会话，服务继续运行
relay-server status           # 用退出码检查服务是否可达
relay-server --help
```

如果 PATH 中没有 `~/.local/bin`，使用完整路径。列表中的 `attached` 表示已连接，`detached` 表示可恢复。手机「会话菜单 → 连接详情」显示前八位 ID，可复制完整 ID。`stop` 接受 8 到 32 位小写十六进制唯一前缀，前缀有歧义时拒绝执行。仅需停止服务可运行 `systemctl --user stop relay-ssh.service`。如需长期停用，先在客户端关闭对应服务器的持久会话，再执行 `systemctl --user disable --now relay-ssh.service`。

## 键盘与手势

- 底排依次为 **123、逗号、空格、句点、回车**。字母层没有独立数字行，在 Q 到 P 明显上滑可输入 1 到 0。短滑、斜滑和抬手前回拉都可减少误触。点「123」进入数字和符号层，点「ABC」返回。
- 点按 Ctrl、Alt、Shift 组合下一键，也可按住组合。长按锁定后再点解除。第一排依次是 ESC、CTRL、^B、ALT 和方向键，`^B` 发送 Ctrl+B。TAB 在第二排最左侧。逗号可直接用于 Neovim Leader。
- 空格右侧的句点键，点按输入 `.`，上滑切换到内置 Rime 万象全拼，点「中/英」切回。空格确认首选，右侧箭头展开候选，拼音在本地组词。采用[九组模糊音](native/wanxiang/README.md)，启用万象错序纠正和 Rime 相邻按键纠错。语法模型需手动下载，不使用 Lua 和用户词频学习。
- 双指缩放或用「会话菜单 → 终端字号」调整，范围为 6–30 sp，点「还原」恢复 11 sp。字号自动保存，切换标签和重启后继续生效。长按终端可选取可见文字。
- 在「会话菜单 → 安全区」中拖动滑块或点加减号，调节终端左右边距（每侧 0–24 dp，默认 1 dp）、上边距和下边距（各 0–48 dp，默认 6 dp）。拖动时实时预览并自动保存。「终端清零」同时去除终端四边留白，保留独立的键盘底部留白（自动或额外 0–80 dp）。键盘还可以单独上移 0–24 dp，默认 2 dp。
- 状态栏与标签栏同色。打开「隐藏状态栏」可在终端全屏显示，回到服务器列表时会自动显示系统状态栏。系统报告的屏幕挖孔区仍会保留。
- 内置键盘的功能键行已压低，默认键帽配色统一。在「键盘与手势」中可试敲轻盈、清脆和扎实三种手感，默认为清脆。优先用系统振动器支持的短促效果，其他设备回退到短震。全局振动总开关和设备厂商策略仍可能限制震动。

## 图片与文件传输

- 支持 Kitty 图形协议的直接传输，能显示 PNG、RGB、RGBA 和 zlib 压缩图像。终端上报字符和像素尺寸，支持鼠标点击和滚动。禁用按远端路径读取本机文件和共享内存的方式。
- 服务器需安装 trzsz。远端运行 `trz` 后在手机上选取一个文件上传，运行 `tsz 文件名` 后在手机上选择保存位置。支持取消、进度和内容校验，当前限单个普通文件，不支持批量或目录。

## 检查更新

从 0.1.2 开始，在「服务器」右上角点 **⋮ → 检查更新**。旧版请先手动覆盖安装一次。应用仅在手动检查时读取项目专用 transfer 目录里的 `latest.json`，不在后台轮询，不使用 SSH 登录凭据，也不依赖龟龟读书的服务。

发现新版后会显示版本、包大小和更新说明。点「下载并安装」后可以取消或重试。安装前会核对文件大小、SHA-256、包名、版本和签名。首次需要在 Android 设置中允许 PawSSH 安装应用，返回后由系统确认安装。覆盖安装保留已保存的服务器与偏好设置。安装会中断活动会话，请先保存工作。

### 单独下载万象语法模型

在「服务器 → ⋮ → 检查更新」中找到「万象语法模型」，点击「下载并启用模型」。PawSSH 使用 [万象简体中文 LTS 模型](https://github.com/amzxyz/rime-wanxiang-data/releases/tag/LTS)，2026-12-22 版本约 366 MiB。安装包和仓库均不含模型。打开应用、切换中文输入时不下载。再次进入「检查更新」可查看版本并手动更新。

APK 和模型使用独立的 transfer 目录。客户端核对模型清单签名、版本、文件长度、SHA-256 和文件头，校验通过后原子替换应用私有目录内的模型。更新不会覆盖当前拼音输入，所有标签页完成组词后刷新引擎。未安装模型时仍能离线使用万象词库和纠错功能。模型会调整整句排序，也可能降低某些短拼或错拼的首选准确率。

[手动下载](screenshots/model.png) · [持久会话](screenshots/persistent.png) · [服务器菜单](screenshots/server-menu.png) · [会话菜单](screenshots/session-menu.png) · [跳板机安装确认](screenshots/relay-install.png)

## 构建与签名

项目沿用读书应用的 Gradle Wrapper 和 Nix Android 工具链。仓库已包含 JNI 库，在项目根目录执行以下命令即可构建、验证签名并生成 `dist/PawSSH-<版本>.apk`。为兼容已安装客户端，更新目录沿用内容相同的 `RelaySSH-<版本>.apk` 和原包名 `dev.relay.ssh`。

```sh
nix develop ./tools/android -c bash tools/build.sh
```

**请将整个 `.signing/` 目录加密备份**，包括 `relay.jks` 和 `signing.properties`。首次构建会自动生成本项目独立签名。换机器构建升级包时，先恢复原签名目录。请勿将签名文件提交到仓库或与 APK 一起分发。

仅在修改原生层时需要 NDK r28c。设置 `ANDROID_NDK_HOME` 后，修改 JNI 桥接代码 `native/relay.c` 时运行 `bash tools/build-native.sh`，再重新打包。若要从源码重建 libghostty-vt 1.1.0，先运行 `bash native/ghostty/rebuild.sh`，它会下载并校验上游源码、依赖和 Zig 0.17.1。

修改中文输入桥接后运行 `bash tools/build-rime-jni.sh`，重建依赖见 [Rime 引擎](native/rime/README.md) 和 [万象拼音](native/wanxiang/README.md)。服务端也链接 libghostty-vt。单独重建 Linux 静态库可运行 `bash native/ghostty/rebuild.sh --linux-only`，无需 Android NDK。修改 `server/relay-server.c` 后用 Zig 0.17.1 执行 `bash tools/build-server.sh`，更新 APK 内的两个静态 Linux 程序。

## 发布静态更新

1. 递增 `build.gradle.kts` 中的 `versionCode` 和 `versionName`，在 `releases/<versionName>.txt` 写中文更新说明。
2. 运行上面的签名构建命令，同时生成 `dist/latest.json`。运行 `python3 -B -m unittest discover -s tools -p 'test_*.py'` 检查清单和发布逻辑。
3. 确认 APK、说明和版本号无误。以下命令使用本机已登录的 `transfer`，将项目专属目录替换为本次发布的签名 APK 和清单，并回读校验。持有固定链接的人可以下载。构建命令本身不会上传。

```sh
nix develop ./tools/android -c python3 -B tools/publish.py
```

`update-url.txt` 同时用于客户端和发布脚本。保持目录地址不变，已安装的客户端才能继续发现新版本。脚本拒绝降级或替换同个版本号下的 APK。

### 发布模型

使用 JDK 和项目签名文件执行以下命令，替换文件路径、版本号及署名说明。脚本仅将模型、签名清单和署名说明上传至 `model-url.txt` 对应的模型目录，回读校验大小和摘要。每次修改模型时递增 `--code`。不要将签名文件和模型放入 assets。

```sh
python3 -B tools/publish_model.py --file /path/to/wanxiang-lts-zh-hans.gram --code 1 --version LTS-20261222 --notice /path/to/NOTICE.txt
```

## 验证范围

Android 16 模拟器已从带有更新入口的低版本测试构建，通过 transfer 和 Android 系统安装器升级到正式的 0.1.2，升级后保留原有的三条服务器配置。测试还覆盖了拒绝授权后重试、已是最新、清单格式错误、校验值不符、异包、异签和拒绝降级。正式版 0.1.1 中没有更新入口。

`bash tools/check-ssh-deps.sh` 校验 SSH 依赖。安装 Python 的 `asyncssh` 和 `bcrypt` 并准备 JDK 17 或更高版本后，运行 `python3 tools/test-ssh.py`。该测试用两个临时回环服务验证密码、带口令的 Ed25519 私钥、单跳、指纹不匹配拒绝、中文及控制键收发、PTY 调整和关闭，不访问个人服务器。

`python3 -B -m unittest discover -s tools -p 'test_*.py'` 覆盖发布、隔离安装、真实 PTY、会话恢复和 CLI。安装测试在临时 HOME 中模拟 systemctl，不会启动本机的用户服务。准备好 trz、tsz、JDK 和 org.json 后可运行 `bash tools/trzsz-test.sh`。

Android 16 x86_64 模拟器已验证多标签、跳板、字体与安全区持久化、万象拼音、图片回放、单文件往返、菜单安装与取消、手动下载模型和应用强制停止后的会话恢复。截图使用临时测试服务，终端浏览器页面和传输测试中的旧名称是测试内容。尚未在 ARM 真机或真实远程 systemd 用户环境验证。
