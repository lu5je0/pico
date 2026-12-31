# pico

**简体中文** · [English](README.en.md)

pico 是一款运行在 Linux、macOS 和 Android 上的原生终端。

在桌面上，启动 pico 就能使用本地 Shell。你可以用标签页管理项目，在编辑器旁边开一个分屏跑测试，稍后再回来继续使用原来的 Shell 和分屏布局。在 Android 上，你可以接入本机 Termux，使用手机上已安装的命令。

[下载安装包](https://github.com/lu5je0/pico/releases) · [桌面指南](desktop/README.md) · [Android 指南](docs/android.md) · [Lua 扩展 API](LUA_API.md)

![在 pico 的分屏中用 Neovim 修改 Python 配色脚本、预览色板并运行测试](docs/screenshots/pico.gif)

## 开始使用

### Linux 和 macOS

启动 `pico`，左键点 **＋** 新建本地标签。在本地 Shell 中运行 `pico split right`，就在当前目录打开右侧分屏。要复现上图的布局，接着在右侧运行 `pico split down`。

| 操作 | 默认快捷键 |
| --- | --- |
| 新建标签 | `Alt+T` 或 `Ctrl+B` 后按 `C` |
| 左右分屏 | `Ctrl+B` 后按 `%` |
| 上下分屏 | `Ctrl+B` 后按 `"` |
| 切换到下一个分屏 | `Ctrl+B` 后按 `O` |

- **恢复会话**　[本地持久化](desktop/README.md#本地终端持久化)默认开启。右键标签选择「隐藏并保留会话」，程序会继续运行。稍后在「恢复会话」中选择「恢复整组」，可还原分屏方向、比例和焦点。点叉会结束对应的 Shell。
- **定制终端**　在 `~/.config/pico/config.toml` 中修改[快捷键](desktop/README.md#快捷键)，或[按主机和屏幕设置外观](desktop/README.md#按主机和屏幕配置)。用 [Lua](LUA_API.md) 定制滚轮速度和粘贴行为，也可以[从命令行控制窗格](desktop/README.md#在本地终端控制-pico)。

### Android

安装并初始化 Termux 后，在 pico 的「服务器」页点 **⋮ → 本机 · Termux**，按[本机接入指南](docs/android.md#本机-termux)完成配置和授权。点按 **＋** 新建本机标签，长按 **＋** 选择连接目标。点空格右侧的「中/英」切换万象拼音。

## SSH 连接与跨设备会话

内置的 SSH 客户端支持直连和单跳。桌面端右键点 **＋** 选择服务器，Android 端在「服务器」页保存目标后点选连接。普通 SSH 连接无需安装 pico-server。

要在电脑和手机上共用一个远端 Shell，可以在客户端选择安装 [pico-server](server/README.md)。经跳板机连接时，服务只安装到跳板机。两端分别保存相同的账号、目标和跳板关系，就能从「恢复会话」加入在线会话或继续已断开的会话。输入命令时，远端采用当前设备的终端尺寸，另一台设备等比预览。

[手机预览](docs/screenshots/mobile-preview.png) · [输入后接管](docs/screenshots/mobile-active.png) · [图片与文件传输](docs/android.md#android-图片与文件传输)

## 使用注意事项

**剪贴板访问**　前台正在操作的终端支持 OSC 52 读写系统剪贴板中的文本，无需确认。后台标签和共享会话的预览端不能访问。远端程序也能读取你刚复制的密码、验证码等内容，请只在可信的会话中使用。

**请只使用可信的跳板机。** 创建持久化跳板会话时，配置的跳板机能读取已保存的目标密码。关闭该目标的持久化即可使用普通 SSH 转发。首次连接时请核对主机指纹。

## Kitty 多光标

桌面端和 Android 支持 Kitty 多光标协议。编辑器指定额外光标的位置、形状和颜色，并负责同步编辑。在普通 Shell 中运行下面的命令，查看块形、竖线、下划线和跟随主光标的效果。两秒后自动清除额外光标。

```sh
printf '\033[>1;2:1:2 q\033[>2;2:1:5 q\033[>3;2:1:8 q\033[>29;2:1:11 q'
sleep 2
printf '\033[>0;4 q'
```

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
