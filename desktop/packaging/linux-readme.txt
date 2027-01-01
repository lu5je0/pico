pico · Linux x86_64

在解压后的目录运行 ./bin/pico 即可启动。运行 ./install.sh 会将程序放入
~/.local/bin，在用户的应用菜单添加 pico，并保留当前默认终端。再次运行可升级。

GitHub Actions 的 Linux 包在 Ubuntu 24.04 上编译。需要兼容的 glibc、Wayland 会话、
Vulkan 驱动、XKB、Fontconfig 和 OpenSSH。保存密码需要支持加密会话的
Secret Service。NixOS 请使用对应的 Nix 包，或在项目提供的开发环境构建。

运行 pico --help 查看本机配置与会话文件的位置。安装脚本不会改动服务器和凭据。
首次从逐条存储密码的旧版升级时，请在服务器编辑器中重新保存密码。
卸载时删除 ~/.local/bin/pico，并从用户数据目录删除以下文件。

  applications/io.pico.desktop.desktop
  icons/hicolor/scalable/apps/io.pico.desktop.svg
  icons/hicolor/256x256/apps/io.pico.desktop.png

用户数据目录默认为 ~/.local/share，也可以通过 XDG_DATA_HOME 指定。
