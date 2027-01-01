# pico

**简体中文** · [English](README.en.md)

pico 是一款运行在 Linux（Wayland）、macOS 和 Android 上的原生终端。

在桌面上，启动 pico 就能使用本地 Shell。你可以用标签页管理项目，在编辑器旁边开一个分屏跑测试，稍后再回来继续使用原来的 Shell 和分屏布局。

[下载安装包](https://github.com/lu5je0/pico/releases) · [桌面指南](desktop/README.md) · [Android 指南](docs/android.md) · [Lua 扩展 API](LUA_API.md)

![在 pico 的分屏中用 Neovim 修改 Python 配色脚本、预览色板并运行测试](docs/screenshots/pico.gif)

## SSH 连接与跨设备会话

内置的 SSH 客户端支持直连和单跳。桌面端右键点 **＋** 选择服务器，Android 端在「服务器」页保存目标后点选连接。普通 SSH 连接无需安装 pico-server。

要在电脑和手机上共用一个远端 Shell，可以在客户端选择安装 [pico-server](server/README.md)。经跳板机连接时，服务只安装到跳板机。两端分别保存相同的账号、目标和跳板关系，就能从「恢复会话」加入在线会话或继续已断开的会话。输入命令时，远端采用当前设备的终端尺寸，另一台设备等比预览。

[手机预览](docs/screenshots/mobile-preview.png) · [输入后接管](docs/screenshots/mobile-active.png) · [图片与文件传输](docs/android.md#android-图片与文件传输)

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
