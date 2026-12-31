# pico

pico 是一款原生 SSH 客户端。电脑和手机能同时加入一个远端 Shell，共享输入和画面。输入命令时，远端自动采用当前设备的终端尺寸，另一台设备等比预览。

[下载 Android、Linux 和 macOS 安装包](https://github.com/lu5je0/pico/releases) · [版本更新与验证](docs/releasing.md)

## 开始使用

| 平台 | 入口 | 说明 |
| --- | --- | --- |
| Linux、macOS | 启动 `pico`，左键 **＋** 打开本地终端，右键 **＋** 选择服务器 | [桌面安装与快捷键](desktop/README.md) · [Lua 扩展 API](LUA_API.md) |
| Android | 保存服务器后点选连接。点空格右侧的「中/英」切换万象拼音 | [手机操作](docs/android.md) · [构建与测试](android/README.md) |
| 持久化服务 | 在客户端明确选择安装。单跳时服务只安装到跳板机 | [服务端部署、升级与 CLI](server/README.md) |

两端分别保存相同的账号、目标和跳板关系。桌面从左上角菜单进入「恢复会话」，手机从顶部进入。可直接加入在线会话，也可继续已断开的会话。桌面端想留着 Shell 稍后继续用时，右键标签选「隐藏并保留会话」。点叉会结束对应的 Shell。

**剪贴板访问**　前台正在操作的终端支持 OSC 52 读写系统剪贴板中的文本，无需确认。后台标签和共享会话的预览端不能访问。远端程序也能读取你刚复制的密码、验证码等内容，请只在可信的会话中使用。

**请只使用可信的跳板机。** 创建持久化跳板会话时，配置的跳板机能读取已保存的目标密码。关闭该目标的持久化即可使用普通 SSH 转发。首次连接时请核对主机指纹。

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
- 持久化服务的源码、协议说明、两种架构的发布程序和测试集中在 [server](server/)。


## Kitty 多光标

桌面端和 Android 支持 Kitty 多光标协议。编辑器指定额外光标的位置、形状和颜色，并负责同步编辑。可在普通 Shell 中运行下面的命令，查看块形、竖线、下划线和跟随主光标的效果。两秒后自动清除额外光标。

```sh
printf '\033[>1;2:1:2 q\033[>2;2:1:5 q\033[>3;2:1:8 q\033[>29;2:1:11 q'
sleep 2
printf '\033[>0;4 q'
```
