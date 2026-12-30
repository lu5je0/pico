# pico 架构与维护指南

一个仓库维护两个独立客户端和一个可选的 Linux 用户服务。客户端直接使用 SSH。新建持久化会话时，SSH 在托管主机上运行 `pico-server` 客户端，后者通过当前用户的 Unix 套接字与常驻进程通信。普通连接只探测服务，安装入口才会写入程序和 systemd 单元。

## 在哪里改

| 需求 | 负责的目录 | 验证入口 |
| --- | --- | --- |
| 桌面窗口、标签、分屏、设置 | [desktop/src/app](../desktop/src/app/) | 桌面测试与实际窗口 |
| 三端终端字形、基线和缓存 | [pico-raster](../shared/pico-raster/) 和 [内置字体](../shared/assets/) | 在 desktop 目录执行 `cargo test --locked -p pico-raster` |
| 三端 Kitty 图片定位、裁剪、转色 | [图片读取](../shared/kitty_image.h) 和 [像素转换](../shared/image_pixels.h) | [跨架构像素测试](../desktop/tests/image_pixels.c) |
| 桌面网格绘制、鼠标、输入法、VT | [desktop/src/terminal](../desktop/src/terminal/) 和 [C 桥](../desktop/native/vt.c) | 字符、图片和坐标单测 |
| Linux PTY、OpenSSH、密钥环和发现 | [desktop/src/transport](../desktop/src/transport/) | 传输单测、回环 SSH |
| 手机界面、连接、中文输入、文件传输 | [Android 源码](../android/src/main/java/io/pico/android/) | [Android 主机测试](../android/README.md#主机测试) 与模拟器 |
| Android 终端绘制 | [GPUI 场景桥接](../android/gpui/src/lib.rs)、[OpenGL ES 后端](../android/src/main/java/io/pico/android/GpuiGrid.java) | [重建与像素检查](../android/README.md#终端绘制) |
| Android 原生接口和词典 | [JNI](../android/src/main/cpp/) 与 [原生依赖](../android/native/) | 重建对应 ABI，检查 APK |
| 桌面本机服务与管理命令 | [Unix 客户端](../desktop/src/transport/local.rs)、[本地入口](../desktop/native/local_server.c)、[共享 PTY 主机](../server/src/host.inc) | [本机隔离回归](../desktop/tests/local_sessions.py) |
| 常驻进程、快照、共享输入、认证 | [server/src](../server/src/) | [server/tests](../server/tests/) |
| 安装模板、能力探测、部署单元 | [server/assets/relay](../server/assets/relay/) | 安装测试与客户端兼容性 |
| Android 发布目标 | [android/repository.txt](../android/repository.txt) | 发布脚本单测 |
| 会话发现与恢复校验、视口、ZMODEM 协议 | [shared/pico-core](../shared/pico-core/) | Rust 单测、JNI 回环与双端联调 |
| 跨端字体及其许可 | [shared/assets](../shared/assets/) | 成品资源校验 |

## 客户端边界

三端共用终端渲染逻辑，具体约定见 [AGENTS.md](../AGENTS.md)。以 Kitty 图片为例，libghostty 解析协议，`pico_next_image` 计算可见位置，`pico_read_image` 校验源数据，`pico_copy_pixels` 按目标格式和行跨度转换像素。桌面端向 GPUI 提交 BGRA，Android 为 OpenGL ES 上传预乘透明度的 RGBA。两种输出格式都由同一模块生成，ARM64 使用 NEON，支持 AVX2 的 x86-64 处理器使用 AVX2。新增指令集实现时，运行同一组裁剪、透明度和行跨度测试。

文字网格由三端共用的 [terminal_cells.h](../shared/terminal_cells.h) 从 libghostty 的脏行读取。每个终端只缓存原始单元格自身能确定的字段。样式编号只在当前行内复用，换行后重新解析颜色。组合字符的附加码点也必须从当前单元格读取。桌面端以解析后的内容逐行比对滚动，只有文字、颜色、宽度和修饰完全相同时才搬移旧行。未绘制的中间快照不能充当上一帧的 GPU 缓存。

桌面端用独立的通知标记终端画面变化。如果一帧只有画面变化，GPUI 重放窗口静态部分的绘制指令，在原有裁剪范围内重绘终端，保留命中区域、焦点和输入法处理器。需要变更元素树、命中区域或事件监听器时必须通知视图本身。例如标题、鼠标上报模式和退出状态发生变化时需要完整布局。颜色表尽量保持相同的槽位，避免滚屏时仅因颜色出现的顺序改变就要重新上传整行字形。

桌面程序的 [main.rs](../desktop/src/main.rs) 负责命令行参数、密码助手和 GPUI 引导。窗口拥有标签和分屏树，每个终端面板独立拥有一个 VT、一条 PTY 连接和一份可绘制画面。窗口只处理菜单和会话动作。网络、凭据请求和子进程读写在后台执行，终端按收到的顺序消费事件。扩展到其他平台时，优先替换 [Unix 进程管理](../desktop/src/transport/linux.rs)、凭据后端和原生库构建目标，复用键位、分屏与终端几何计算。

Android 是独立的 Gradle `:android` 模块。运行代码位于 `src/main`，主机回归测试位于 `android/tests`。Java 与 JNI、Rime 的边界及各自构建步骤见 [模块说明](../android/README.md)。桌面直接依赖 [pico-core](../shared/pico-core/)，Android 通过 [C 适配层](../android/src/main/cpp/pico_core.c) 调用同一份 Rust 实现。共享代码解析持久化目录和视口消息、计算预览比例、处理 ZMODEM 协议。设备端负责连接、文件选择、窗口和输入。两端配置、密钥和会话引用各自独立保存。

分屏布局由桌面端记录。本地记录位于本机服务运行目录下的 `layouts-v1`，SSH 记录位于首跳账号的 `${XDG_STATE_HOME:-$HOME/.local/state}/pico/layouts-v1`。每条记录仅含会话 ID、分组 ID、焦点标记、分屏路径及比例。客户端只将有效记录关联到同一账号的实时会话列表，恢复前仍校验目标与会话身份。

## 尺寸、输入和重连

1. 每台设备独立报告物理窗口能容纳的列数、行数和像素尺寸。托管端以最近输入者为准，在写入新输入前切换 PTY 尺寸。
2. 新加入的设备用服务端网格显示快照和实时输出。预览缩放仅影响绘制与坐标换算。预览端不会自动回复终端查询，防止抢占输入权。
3. 修改视口消息时，同时检查 [服务端协议](../server/README.md)、[共享解析](../shared/pico-core/src/viewport.rs)、[桌面适配](../desktop/src/transport/viewport.rs) 和 [Android 流解析](../android/src/main/java/io/pico/android/RelayViewport.java)。覆盖消息被分在不同数据包、非法尺寸、同尺寸切换操作方和旧服务回退。
4. 一次性转交目标密码仅用于用户新建的持久化跳板会话。主机指纹验证和用户登录不依赖终端输出字符串。查找、预览或恢复时不应再次转交目标密码。

## 共享资源和发布

[third_party/ghostty](../third_party/ghostty/) 保存同一版本的头文件、许可、重建脚本和静态库。Android 用 ABI 命名的归档，Linux 服务端用 musl 归档，Linux 桌面用 GNU 归档。macOS 从校验过的官方 XCFramework 提取静态库。切换依赖时请分别检查各目标的 ABI。

Android Gradle 将 `android/src/main/assets`、`shared/assets` 和 `server/assets` 合并为一个 assets 根。桌面编译时直接嵌入同一份字体、服务端程序、探测模板及安装单元。修改服务端后先重建并检查两个架构，再编译两端。

保留 Android 应用 ID、签名、旧更新文件名、模型签名域、已有密钥环记录和现有 OSC 协议标识。改名不会自动迁移这些兼容协议。不要把本机密钥、密码、服务器列表或恢复记录加入版本库。已发布 APK 的版本号和摘要保持不变。重新构建后即使只有 Git 元数据变化，也需使用新版本号才能再次发布。

## 本地检查

以下命令在仓库根目录逐项运行。签名、NDK、JDK、Zig 与 Python 依赖要求见各模块的说明文档。

```sh
(cd desktop && nix develop "path:$PWD/dev" -c cargo test --locked -j 2)
python3 -B -m unittest discover -s tools -p 'test_*.py'
bash tools/check-ssh-deps.sh
cargo test --manifest-path shared/pico-core/Cargo.toml --locked --features ffi -j 2
python3 -B tools/test-ssh.py
python3 -B tools/test-recovery.py
bash tools/zmodem-test.sh
bash tools/build-server.sh --check
python3 -B tools/check-artifacts.py
```

最后一步读取本地 `dist`，检查 APK、清单、JNI 和两端嵌入资源。单端开发时可以只传 `--desktop dist/pico` 或 `--apk dist/pico-<版本>.apk`。这些检查不会部署服务或上传文件。

## 桌面性能回归

打开一个新的本地标签，在项目根目录运行 `python3 -B tools/bench-terminal.py`。脚本会清屏、产生约 24 MiB 回滚内容并读取终端响应。窗口至少保留 100 列、35 行，运行中请勿打字或改变大小。对比版本时使用相同的字体、缩放、行列和物理像素尺寸，交替运行。输出中的网格依次为行数、列数、总像素宽度与高度。

吞吐量以 MiB/s 计，每批通过光标位置查询确认终端已处理输入。回显和整屏更新用同样的查询统计中位数和第 95 百分位耗时。画面测试按每秒 60 次发送 35 行输出。要测显示延迟，还需记录输入事件与合成器第一次显示变化的帧时间。

macOS 上用单独的测试窗口运行原始模式 PTY，收到空格后立即切换固定区域的背景色。向测试进程定向发送按键，用同一个主机时钟记录发送、子进程读入和 ScreenCaptureKit 首个变色帧的 `displayTime`。按键间隔应大于最慢一次回显，并与刷新周期错开。比较普通本地标签和本地持久化标签时，保持窗口网格一致。这个测量包含合成器延迟，不包含实体键盘和屏幕面板的响应时间。

Linux 可在隔离的 Wayland 会话中用虚拟键盘输入，记录 PTY 收到按键和合成器首次输出对应色块的时间。分别测试 60 Hz 和 120 Hz，固定终端行列、内容、按键序列和窗口状态。合并显示的连续按键需另行统计。AMD GPU 上按进程读取 DRM fdinfo 的 `drm-engine-gfx` 累计时间，以同一轮按键前后的差值比较客户端绘制成本。该值不包含合成器开销。

Linux、macOS 和 Android 使用 `shared/pico-raster` 绘制 JetBrains Mono NL 覆盖的单码点终端字符。四个字形文件依次对应常规、半粗、斜体和半粗斜体。FreeType 关闭 hinting，保留字形轮廓，将轮廓字号和基线对齐到最近的物理像素，保留原有终端网格尺寸。缓存原始 8 位灰度蒙版，同一字形在不同配色下共用图集条目。字形缓存由渲染线程独占，字号或行高变化时失效。桌面端将蒙版交给 GPUI 单色图集，Android 将蒙版上传到 OpenGL ES 图集。普通文字、选区和块状光标都向着色器传递当前前景色与背景色。Metal、WGSL 与 OpenGL ES 使用相同的合成规则。在顶点阶段将 sRGB 转为线性颜色，以线性亮度差计算混合权重。在片元阶段用该权重混合原始覆盖率与其 1/1.7 次幂，乘 1.3 后限幅，在线性空间合成再转回 sRGB。仅内置字形使用此路径。字体未覆盖的文字、组合字符和彩色 Emoji 保持平台排版，FreeType 错误单独报告。

Android 的 Gradle 任务按输入变化重建两个 ABI 的原生库，详情见[原生库构建](../android/README.md#资源和原生库)。回归测试可在相同物理字号下分别输出普通体和半粗体的 `vim/init.lua`，对比点的位置和字脚，再核对中文、组合字符、斜体和装饰线。高吞吐量测试还应覆盖 PTY 输出队列已满时的输入与缩放，避免读写相互阻塞。
