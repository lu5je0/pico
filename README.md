# pico

**简体中文** · [English](README.en.md)

**一款极速、轻量、可扩展的 GPU 加速终端。**

pico 原生支持 Linux、macOS 和 Android。桌面端基于 Rust 和 GPUI 构建，三端共用 libghostty-vt 终端核心。

[下载安装包](https://github.com/lu5je0/pico/releases) · [桌面指南](desktop/README.md) · [Android 指南](docs/android.md) · [Lua 扩展 API](LUA_API.md)

![在 pico 的分屏中用 Neovim 修改 Python 配色脚本、预览色板并运行测试](docs/screenshots/pico.gif)

## 特性

- **高性能渲染** — GPU 加速、SIMD 优化、增量重绘与滚屏复用，兼顾高吞吐量和低输入延迟。[性能测试 →](docs/performance/README.md)
- **Kitty 协议** — 直接在终端中显示图片。桌面端还支持 Kitty 键盘、剪贴板和桌面通知协议。
- **原生文件传输** — 内置 ZMODEM，运行 `rz` 选择文件上传，运行 `sz 文件名` 下载文件。
- **Lua 扩展** — 支持通过 Lua 编程定制桌面端行为。
- **标签与分屏** — 用标签页管理项目，水平或垂直分屏，随时放大单个分屏或恢复工作区。
- **内置 SSH** — 支持跳板机、持久化会话和跨设备会话共享。

## 开发

从仓库根目录运行。构建 Android 前请先[配置 NDK 和 Rust 目标](android/README.md#构建)。默认构建只生成本地文件，发布和安装分别由独立命令执行。

```sh
bash desktop/build.sh
nix develop ./tools/android -c bash tools/build.sh --max-workers=2 :android:assembleRelease
python3 -B tools/check-artifacts.py
```

- [架构与维护指南](docs/architecture.md) 说明代码归属、共享资源、兼容性和测试入口。
- [发布指南](docs/releasing.md) 说明 Android 签名、静态更新、独立模型发布和回归范围。
- [服务端](server/) 包含持久化服务的源码、协议说明、两种架构的发布程序和测试。

## 许可证

pico 的原创代码采用 [GNU 通用公共许可证第 3 版](LICENSE)（仅限第 3 版，`GPL-3.0-only`）。第三方代码、字体和词库等资源保留各自的许可证和版权声明。
