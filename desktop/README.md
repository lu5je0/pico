# pico

Linux 的原生终端和 SSH 客户端。GPUI 绘制窗口和标签栏，libghostty-vt 解析终端，OpenSSH 负责连接、登录和指纹验证。默认使用 Kitty 的 Gruvbox 配色、12.5 pt 的 JetBrainsMonoNL Nerd Font Mono 和零终端边距。

## 开始使用

启动 `pico` 打开本地登录 Shell。左键点 **＋** 新建本地标签，右键点 **＋** 选择服务器。点左上角菜单按钮可以添加、复制、编辑或删除服务器，修改字号、边距、边框和快捷键。滚动标签栏可以切换会话，拖动标签调整顺序。右键标签可以分屏，拖动分隔线调整宽度。

1. 先在服务器列表里保存直连服务器。可填写 OpenSSH 的 Host 别名，端口和用户名留空时由本机 OpenSSH 配置决定。私钥栏填写本机文件路径。
2. 如果需要单跳，编辑内网目标，点击「跳板机」切换到已保存的直连服务器。持久化跳板连接需要填写目标用户名和跳板机可以解析的地址。通过 `pico --connect 名称` 也能打开已保存的服务器。
3. 首次连接要核对主机指纹。在服务器编辑器输入的密码保存到 Secret Service 密钥环。配置文件只存引用。密钥环不可用时可以留空，在终端里交互登录。首次遇到未知指纹时，OpenSSH 可能在接受指纹后再询问一次密码。
4. 「持久化」默认开启。普通连接只探测服务，未安装时回退到普通 SSH。要启用服务，请在已保存的服务器配置里点「安装或升级持久化服务」并核对安装主机。直连时安装到目标机，经跳板机时只安装到跳板机。详情见 [服务端指南](../server/README.md)。
5. 跳板机上的持久化 Shell 用它自己的 OpenSSH 登录目标。已保存的目标密码会在新建持久化跳板会话时自动通过经过验证的 SSH 通道转交。**跳板机及其管理员能读取这次转交的密码**，请只配置可信的跳板机。恢复和后台查询不发送目标密码。桌面端没有把自己的私钥复制到跳板机。

## 手机和电脑共用会话

两端分别保存相同的服务器和跳板关系。安装 1.3.2 服务后，启动客户端会自动查询已开启持久化的服务器。后台只使用已知指纹、可用密钥或已解锁的已存密码，最多同时查询两台。看不到列表时先手动连接核对身份。凭据和配置各自保存在本机。

- 桌面点左上角的菜单按钮 → 恢复会话，手机点[顶部的恢复按钮](../docs/screenshots/recovery.png)。选中同一会话即可接入，绿色圆点表示已有持久会话。列表只展示能匹配本机已保存目标的记录。
- 两端共享输入和画面，新接入的设备按比例预览完整终端，按键输入后接管远端尺寸。只有当前操作端的窗口调整会改变共享网格。查看[手机实测](../docs/screenshots/android-shared.png)可见同一进程先后收到两端命令。
- 主动关闭桌面标签只断开该客户端。远端 Shell 正常退出后，自动关闭对应分屏或标签。网络异常保留重连入口。恢复列表右侧的 **×** 经确认后会结束远端会话，其他客户端也会断开。主机或服务重启后原有进程无法恢复。

## 快捷键

沿用 Kitty 的 `map` 语法。前缀 `Ctrl+B` 松开后再按下一键。支持的操作和出厂映射见 [keys.rs](src/keys.rs)。选择「侧栏菜单 → 快捷键」修改，或编辑 `~/.dotfiles/pico/keys.conf` 后按 `Ctrl+B` 再按 `R` 重载。

| 按键 | 操作 |
| --- | --- |
| Alt+T 或 Ctrl+B C | 新建本地标签 |
| Ctrl+B N / P / 1–9 | 下一个、上一个或指定标签 |
| Ctrl+B W / H | 选择标签或从可见内容中选择路径 |
| Ctrl+B % / " | 左右或上下分屏 |
| Ctrl+B O / U / = | 切换、移动分屏或均分空间 |
| Ctrl+B Q / Shift+Q / M | 移到新标签、新窗口或已有标签 |
| Ctrl+B X | 关闭当前分屏 |
| Ctrl+B Ctrl+B | 向终端发送 Ctrl+B |
| Ctrl+Shift+C / V | 复制选区或粘贴 |
| Ctrl+Shift+加号 / 减号 / 0 | 临时调节或重置字号 |
| Ctrl+, | 打开设置 |

```conf
map alt+j new_tab
map ctrl+b>z next_tab
map alt+t no_op
```

后面的映射优先，`no_op` 取消映射。只接受内置命令，不会执行外部 Kitty 插件。默认配置目录为 ~/.dotfiles/pico，可用 PICO_CONFIG_DIR 指定独立目录。settings.json 保存外观，keys.conf 保存快捷键，servers.local.json 保存本机服务器和密钥环引用并默认由 Git 忽略。会话记录位于 $XDG_STATE_HOME/pico/sessions.json，默认在 ~/.local/state/pico 下。

## 构建

在仓库根目录执行以下命令。第一个命令生成 `dist/pico`，第二个把程序和图标安装到当前用户目录，保留现有的默认终端。

```sh
bash desktop/build.sh
bash desktop/install.sh
pico --version
```

NixOS 构建脚本使用 [dev/flake.nix](dev/flake.nix) 提供的工具链。其他 glibc Linux 环境需要 Rust 2024 工具链、C 编译器、pkg-config、Fontconfig、FreeType、XKB、XCB、Wayland 和 Vulkan 开发库，运行时需要 Vulkan 驱动和 OpenSSH。保存密码需要 secret-tool 和 Secret Service。NixOS 编译的二进制依赖这台机器上的 Nix 运行库，在其他发行版上请从源码构建。

```sh
cd desktop
nix develop "path:$PWD/dev" -c cargo test --locked -j 2
```

当前面向 glibc Linux x86_64 与 aarch64。仓库附带两种架构的 libghostty-vt 1.1.0 静态库，可运行 [重建脚本](native/rebuild-ghostty.sh)。Linux PTY、进程和凭据处理在 [transport](src/transport) 下，UI 和 VT 适配层独立。支持系统输入法和 Kitty 协议的直传静态图片，禁用图片文件路径和共享内存。桌面端暂未集成 Android 的内置拼音键盘和 trz/tsz 文件选择器。
