# pico

Linux 和 macOS 的原生终端和 SSH 客户端。GPUI 绘制窗口和标签栏，libghostty-vt 解析终端，OpenSSH 负责连接、登录和指纹验证。默认使用 Kitty 的 Gruvbox 配色、JetBrainsMonoNL Nerd Font Mono 和零终端边距。

桌面使用 [GPUI](../third_party/gpui/PICO.md) 绘制界面和终端网格，libghostty-vt 处理终端状态。[共享 Rust 核心](../shared/pico-core/) 负责会话清单与恢复校验、预览尺寸和 ZMODEM 协议。前台终端收到按键回显时可以提前提交画面，连续输出仍按正常帧调度绘制。

## 开始使用

启动 `pico` 打开本地登录 Shell。左键点 **＋** 新建本地标签，右键点 **＋** 选择服务器。点左上角猫脸 →「服务器」，点击名称连接，点击右侧铅笔或按 F2 编辑。添加、复制和删除也在这里。滚动标签栏可以切换会话，横向拖动标签调整顺序。多标签时拖出标签栏松开会拆成新窗口，拖到同一进程的另一个 pico 窗口可以并入，原分屏和 Shell 一起保留。macOS 上拖到目标窗口出现「并入此窗口」后即可松手，放在标签栏可指定插入位置，放在正文会追加到末尾。最后一个标签也能并入另一窗口。Wayland 下跨窗拖入会追加到末尾。Linux 默认复用同一桌面会话中的实例，使用 `--new-instance` 可单独启动。右键标签会打开该标签的菜单，当前标签保持不变。可直接对后台标签分屏、重命名、移动或关闭。分屏后拖动分隔线调整宽度。

1. 先在服务器列表里保存直连服务器。可填写 OpenSSH 的 Host 别名，端口和用户名留空时由本机 OpenSSH 配置决定。私钥栏填写本机文件路径。
2. 如果需要单跳，编辑内网目标，点击「跳板机」切换到已保存的直连服务器。持久化跳板连接需要填写目标用户名和跳板机可以解析的地址。通过 `pico --connect 名称` 也能打开已保存的服务器。
3. 首次连接要核对主机指纹。服务器编辑器将密码加密保存在本机，服务器配置只存引用。密钥环不可用时可以留空，在终端里交互登录。首次遇到未知指纹时，OpenSSH 可能在接受指纹后再询问一次密码。
4. 「持久化」默认开启。普通连接只探测服务，未安装时回退到普通 SSH。要启用服务，请在已保存的服务器配置里点「安装或升级 pico-server」并核对安装主机。直连时安装到目标机，经跳板机时只安装到跳板机。详情见 [服务端指南](../server/README.md)。
5. 跳板机上的持久化 Shell 用它自己的 OpenSSH 登录目标。已保存的目标密码会在新建持久化跳板会话时自动通过经过验证的 SSH 通道转交。**跳板机及其管理员能读取这次转交的密码**，请只配置可信的跳板机。恢复和后台查询不发送目标密码。桌面端没有把自己的私钥复制到跳板机。

右键单击持久化标签可查看当前分屏的托管主机。经跳板机新建持久化会话时，如果目标机拒绝已保存的密码，标签会保留。修改或清除目标服务器的密码并保存，回到标签按 Enter 重新登录。

### 桌面端密码库

首次保存密码时，pico 生成一把名为 `pico SSH vault` 的随机主密钥。Linux 将它存入 Secret Service 的默认密钥环，macOS 存入登录钥匙串。同一用户在本机保存的服务器和跳板机密码共用这把密钥，各设备独立生成。后台查询不会请求解锁。

pico 用 AES-256-GCM 分别加密密码，密文保存在 `servers.json` 同目录的 `credentials-v1.json`。每条密码绑定对应的用户、主机、端口、私钥路径和凭据引用。清除单条密码时保留主密钥。请勿删除主密钥或将密码文件提交到配置仓库。

从逐条存储密码的版本升级时，服务器和跳板机配置保留。pico 不读取、迁移或删除旧的单独密码条目。需要自动登录时，请在服务器编辑器中重新输入并保存对应密码。已经使用主密钥的 macOS 用户无需重新保存。

macOS 安装包和 Nix 构建使用临时签名，升级后系统可能要求重新授权访问 `pico SSH vault`。系统授权框使用 Mac 的钥匙串密码，终端内的 SSH 密码提示对应远端账号。

## 在当前终端使用 SSH

```sh
pico ssh dev
pico ssh -p 2222 -i ~/.ssh/id_ed25519 user@example.org
pico ssh -J gateway dev
pico ssh -t dev tmux attach
```

`pico ssh` 直接在当前终端运行系统 OpenSSH，可使用 `~/.ssh/config` 的 Host 别名、用户、端口和密钥。交互登录在主机验证和认证完成后复用连接，自动为最终目标准备 `xterm-pico`。安装或验证失败时使用 `xterm-256color`。正常退出时关闭本次专用的 SSH 主连接。命令行选项放在目标主机之前。

非交互远程命令、`-T`、纯转发和显式管理复用连接的命令直接交给 OpenSSH。给远程命令分配终端时用 `-t`，从管道强制分配用 `-tt`。如需使用 Pico 保存的服务器、密码和持久会话，请用 `pico --connect 名称`。

在 Pico 窗格内执行交互式 `pico ssh` 后，用分屏快捷键或菜单打开独立远端 Shell，沿用认证连接、跳板路径和当前分屏最后上报的目录。关闭发起连接的窗格不影响其他分屏。所有远端通道关闭后，OpenSSH 主连接空闲 10 秒会退出。需要主机允许多个 SSH 会话通道。

远端 Zsh、Bash 通过一次性启动文件加载 OSC 7 目录上报，加载后删除，不修改用户启动文件。Zsh 同时更新命令标题。其他 Shell 需自行报告 OSC 7。目录只用于已登记的连接，不按 OSC 内的主机名发起新连接。指定远程命令、在其他终端执行 `pico ssh` 或使用 `pico --connect` 时不注册这种本地分屏。普通 SSH 通道不提供断网持久化。

## 在本地终端控制 pico

在 pico 的本地 Shell 里直接运行子命令。分屏以发出命令的窗格为基准，即使焦点随后移走，也能开在编辑器旁边。macOS 只安装了应用、没有把 `pico` 加到 PATH 时，可以用 `"$PICO_BIN"` 调用同一个可执行文件。

```sh
pico split right --size 40% --keep-focus -- terminal-browser open --no-merge https://example.org
pico split down
pico new-tab --cwd ~/Projects
pico ls
```

| 命令 | 行为 |
| --- | --- |
| `pico split [right\|left\|up\|down]` | 默认向右平分。用 `--size 10%` 到 `--size 90%` 设置新窗格比例，`--keep-focus` 保留原焦点 |
| `pico new-tab` | 在同一个桌面窗口打开新标签 |
| `pico ls` | 用 JSON 列出调用方所在标签的窗格。每项包含 `id`、`caller`、`active`、`local` 和 `persistent` |
| `pico focus ID` | 聚焦同一标签的指定窗格 |
| `pico close ID` | 关闭同一标签的指定窗格，和手动关闭一样会结束对应会话 |

`split` 和 `new-tab` 默认使用调用方当前目录，也可以传 `--cwd 路径`。省略程序时打开本地登录 Shell，遵循本地持久化设置。用 `-- 程序 参数...` 直接在临时 PTY 中执行程序，参数不经过 Shell 解释。程序继承桌面进程的环境。脚本如果修改过 PATH，请将程序解析成绝对路径。

默认在标准输出打印新窗格 ID。指定程序时可加 `--wait`，此时 CLI 等待程序结束并返回其退出码。取消等待会一并关闭对应的临时窗格。比如编辑器可以异步启动以下进程，停止预览时只需结束这个 CLI 进程。

```sh
"$PICO_BIN" split right --keep-focus --wait -- "$(command -v terminal-browser)" open --no-merge "$url"
```

控制接口只接受同一用户的本机 Unix 套接字连接，地址由 `PICO_LISTEN_ON` 指定。不需要网络端口，也不解析终端输出作为控制命令。请勿向 SSH 远端转发这些变量或套接字。请在 pico 启动的本地会话中使用。

## 窗口缩放和输入法

macOS 用 `⌘+`、`⌘-` 和 `⌘0`，Linux 用 `Ctrl++`、`Ctrl+-` 和 `Ctrl+0`。等号键也能放大。缩放只影响当前窗口的标签和分屏，按 0 组合键恢复配置字号。启用 `keys.clear_defaults` 后需要自行绑定 `increase_font_size`、`decrease_font_size` 和 `reset_font_size`。

新终端通过 `TERM=xterm-pico` 识别。桌面端在本地或 SSH 认证成功后自动检查 terminfo，缺少时用 `tic` 将继承 `xterm-256color` 的条目安装到当前用户的 `~/.terminfo`。不需要 root，不替换已有文件。若无编译工具、无写权限或验证失败，本次使用 `xterm-256color`。普通 SSH 使用同一条认证连接，不依赖 sshd 接收 `TERM_PROGRAM`。本机后台与远端服务需要运行新版才支持这一行为，已启动的 Shell 保持原环境。详见 [持久连接的处理](../server/README.md#终端类型)。

Neovim 启用 Kitty 键盘协议后，未绑定的 Command 字母和数字会以 Super 修饰键传入，例如 `<D-i>`。

每个分屏独立处理 [OSC 1337 输入法控制](../docs/ime-protocol.md)。发送 `SetUserVar=ime_enabled=MA==` 暂停输入法，发送 `SetUserVar=ime_enabled=MQ==` 解除暂停。焦点和模式变化立即生效，系统全局输入源保持不变。退出编辑器时应解除暂停，也可以用 `Ctrl+B I` 手动恢复。

## 桌面通知

Linux 和 macOS 支持 [Kitty OSC 99](https://sw.kovidgoyal.net/kitty/desktop-notifications/)。本地或 SSH 程序输出以下序列时，通知显示在运行 Pico 的电脑上。Linux 使用桌面会话的通知服务。macOS 请从 pico.app 启动，首次发送时允许系统通知。

```sh
printf '\033]99;;编译完成\033\\'
printf '\033]99;i=build:d=0;构建完成\033\\'
printf '\033]99;i=build:p=body;测试全部通过\033\\'
```

- 点击通知会定位到原来的标签和分屏。发送时加上 `o=unfocused` 可仅在该分屏失焦时通知，`o=invisible` 可仅在窗口不活跃或标签不可见时通知。
- 同一会话内使用相同的 `i` 更新通知，用 `p=close` 关闭，用 `p=alive` 查询跟踪中的 ID。支持 UTF-8、Base64 分段、静音、点击和关闭回报。Linux 还能向系统请求紧急程度和超时。程序可以用 `p=?` 查询支持的功能。
- 每个分屏最多暂存 16 条分段消息，每条标题和正文合计最多 16 KiB。每秒最多提交 12 次系统通知。暂不显示自定义图标和额外操作按钮。

## 剪贴板与 SSH 截图

桌面端通过 libghostty 处理 [Kitty OSC 5522](https://sw.kovidgoyal.net/kitty/clipboard/index.html) 格式查询、分块读写和 5522 粘贴事件。支持纯文本与 PNG、JPEG、WebP、GIF、BMP、TIFF 图片。一次写入保存首个受支持的表示，无法同时保留 HTML、图片、文本等多种表示。Linux 的主选择区支持文本。OSC 52 仍用于纯文本。

只有当前获得焦点的活动分屏可以读写系统剪贴板，旁观分屏不会回复。前台程序可以主动请求剪贴板数据，读取时没有额外弹窗。请只在可信的远端会话中使用。

在目标机安装 `kitten` 后，可以用 `kitten clipboard -g screenshot.png` 读取本机截图，或用 `kitten clipboard screenshot.png` 把远端图片复制到本机。图片通过当前终端传输。

## Lua 扩展

桌面端内置 LuaJIT。把入口放在 `~/.config/pico/init.lua`，模块放在同目录的 `lua/` 下。每个窗口有独立的 Lua 环境。按 `Ctrl+B` 再按 `R` 重载当前窗口的配置和模块。没有入口文件时不启动 Lua。脚本在本机以当前用户身份执行，只加载可信配置。回调在界面线程执行，应避免耗时操作。

下面的例子让 Zsh 用 `Ctrl+V` 粘贴文本或文件路径。其余程序沿用原来的按键设置。

```lua
local pico = require("pico")

local function tiff_to_png(mime)
    if jit.os ~= "OSX" or mime ~= "image/tiff" then return end
    return {
        mime = "image/png",
        command = { "/usr/bin/sips", "-s", "format", "png", "{input}", "--out", "{output}" },
    }
end

pico.keymap.set("ctrl+v", function(pane)
    if pico.clipboard.has_files() or pico.clipboard.has_image() then
        return pane:prepare_files(function(path_text)
            pane:paste(path_text)
        end, { image_filter = tiff_to_png })
    end
    if pico.clipboard.has_text() then
        return pane:paste(pico.clipboard.text())
    end
    return pico.pass
end, { app = "zsh" })

pico.on("program_changed", function(pane, program)
    pico.log(pane:id(), program and program.state or "clear")
end)
```

- 每个分屏独立跟踪 OSC 7501。条件 `app` 匹配根记录的程序名，省略则适用于所有程序。同一按键由最后一个匹配的绑定处理。返回 `pico.pass` 继续匹配 `[keys.normal]`。菜单和已经开始的组合键优先。
- `pane:program()` 返回根记录或 `nil`。记录包含 `app`、`state`、`kind`、`progress`、`title`、`message`。程序自行上报状态，不能用它验证身份。清除子记录不影响根记录。根记录清除、回到 Shell 提示符或终端重置后，应用专属绑定失效。
- `pane:id()`、`pane:title()`、`pane:is_ssh()`、`pane:hostname()`、`pane:is_persistent()` 和 `pane:paste_events()` 查询当前分屏。手动运行 `ssh` 时，分屏仍属于本地终端。
- 仅按键回调可使用 `pico.clipboard.text()`、`has_text()`、`has_image()`、`has_files()` 和 `mime_types()` 读取剪贴板。每次回调最多执行一次操作，可选 `pane:prepare_files(complete, options)`、`pane:paste(text)`、`pane:paste_image()`、`pane:send_key(key)` 或 `pane:send_text(text)`。多行粘贴需要程序开启括号粘贴。`pane:paste_image()` 需要程序开启 DEC 5522，收到粘贴事件后自行请求图片数据。

### 图片和文件路径粘贴

`pane:prepare_files(complete)` 在按键时获取剪贴板快照。一次最多处理 64 个文件，完成后向 Lua 回调传入一段经过 Shell 引用的路径文本。回调必须显式调用 `pane:paste(path_text)`。整个过程不发送回车。进度卡可取消，取消、传输失败、前台程序或会话发生变化时不会插入路径。

可选的 `image_filter(mime)` 只处理剪贴板中的图片。返回 `nil` 表示原样粘贴，返回表时需指定输出位图的 `mime` 和 `command` 参数数组。第一项是本机可执行文件的绝对路径，`{input}` 和 `{output}` 分别作为独立参数。Pico 在后台直接启动命令，检查退出状态和输出文件类型，再保存或上传。转换失败时会显示错误并停止粘贴。上面的例子在 Mac 上用系统自带的 `sips` 把 TIFF 转成 PNG，远端不需要安装转换工具。复制的普通文件（包括 Finder 中的 TIFF 文件）不执行图片处理。

本地文件直接使用原路径。剪贴板图片会写入本机私有临时目录。远端使用当前连接上的独立 SFTP v3 通道，在最终主机的 `/tmp/pico-…` 下保存图片或普通文件。上传后的文件保留给前台程序使用，可在用完后自行删除。远端需启用 SFTP，持久化跳板需运行 pico-server 1.3.13 或更高版本。只在 Pico 管理的 SSH 标签、显式交互式 `pico ssh` 及其分屏上复用连接。普通 `ssh` 不会登记连接，终端不会从窗口标题猜测目标或另行登录。

内置远程 Zsh 集成通过 OSC 7501 上报 `zsh` 和 `codex`。本地 Zsh 可在 ZLE 行初始化时报告 `zsh`，在 preexec 钩子里按命令报告 `codex` 或清除状态。上面的绑定使用 `app = "zsh"`，为 Codex 注册相同回调时改为 `app = "codex"`。

## 本地终端持久化

Linux 和 macOS 默认开启。第一次新建本地终端时，pico 按需启动当前用户的本地服务。无需 SSH、管理员权限或额外安装。点击左上角猫脸 → **本地终端持久化** 可开关，设置保存在 `config.toml` 的 `local_persistence`，只影响之后新建的本地标签和分屏。

- **蓝点**表示本地持久化，**绿点**表示 SSH 持久化。没有持久化标记的本地终端随标签关闭而结束。
- 右键持久化标签，选择**隐藏并保留会话**。当前窗口移除这个标签，Shell 和其中的程序继续运行。之后从右上角或侧栏的「恢复会话」重新接入。分屏时仅在所有分屏都可恢复时提供此操作，从「恢复会话」选择「恢复整组」可还原分屏方向、比例和上次焦点。点击名称旁的箭头可展开并单独接入某个分屏。已在当前进程打开的分屏会从列表中排除。
- 同一本机或同一首跳账号下的持久化分屏会记录分组。未记录过布局的旧会话仍可单独接入。远端保存布局使用已连接的 OpenSSH 控制通道，需要首跳主机提供 `sh`、`flock`、`awk` 和 `mktemp`。
- 主动关闭分屏、标签或窗口会结束对应的 Shell。macOS 上按 `⌘Q` 弹出退出确认，按 Esc 取消。确认退出时，所有窗口的本地和远端持久化会话都保留，未持久化的终端会断开。进程被强制终止后，点击猫脸 → **恢复会话** 可重新接入。恢复列表和菜单圆点会排除当前桌面进程所有窗口中已打开的会话。新加入的窗口等比预览，输入时接管终端尺寸。会话归当前系统用户所有，其他同用户进程也可接入。
- 「恢复会话」按已断开、在线和本机记录分组。已断开的会话按最近活动时间排序。在线会话加入后共享画面和输入。本机记录表示暂未从服务器确认状态。直接输入主机名或会话 ID 可搜索，用上下键选择、左右键展开或收起分屏组，按 Enter 接入。
- 在 Shell 里执行 `exit`，或在恢复列表点行尾的 **···** 并确认结束，也会结束对应会话。最后一个会话结束后服务空闲约一分钟自动退出。后台进程或系统退出后无法恢复。
- 本地服务只使用 Unix 套接字，优先使用 `$XDG_RUNTIME_DIR/pico-local/server.sock`，没有该环境变量时使用临时目录下按用户隔离的目录。它与通过 SSH 安装的服务独立运行。首次启动时继承桌面进程的 Shell 和环境，每次新建会话单独设置工作目录。

```sh
pico --local-server list
pico --local-server list --json
pico --local-server resume <32位会话ID>
pico --local-server stop <唯一ID前缀>
pico --local-server stop --all
```

运行 `python3 -B desktop/tests/local_sessions.py dist/pico` 可在临时用户目录内测试本机服务的启动、断开、恢复、共享输入、缩放和停止。

## 手机和电脑共用会话

在线编辑主机或跳板机只影响后续连接。当前标签保留原来的连接。重新连接时，客户端核对目标和跳板机，地址变化后不会把旧会话 ID 交给新主机。

新建持久 SSH 会话时，发起设备统一记为「桌面端」。发起设备在创建时记录，之后加入或恢复不会改变该名称。所有能查看此账号会话的设备都能看到该信息。设备名仅用于展示。

结束远端会话时，桌面端在后台通过已有登录凭据检查托管服务上的目标，确认后再结束，不打开临时标签页。后台无法登录时，可选择「仅移除本机记录」，以后查询成功时仍会列出活动会话。


在各设备上保存托管会话的直连服务器或跳板机。客户端启动时会自动查询已开启持久化的服务器。后台只使用已知指纹、可用密钥或已解锁的已存密码，最多同时查询两台。看不到列表时先手动连接核对身份。凭据和配置各自保存在本机。

- 桌面点右上角或侧栏的「恢复会话」，手机点[顶部的恢复按钮](../docs/screenshots/recovery.png)。选中同一会话即可接入，绿色圆点表示已有持久会话。桌面端优先显示本机保存的目标名称。只保存跳板机时，其他跳板会话显示为 `用户@目标地址 · 经 跳板机`，可以加入或结束，无需保存目标。客户端会在操作前重新核对会话进程和目标，不会用列表中的地址新建连接。Android 可从「其他跳板会话」加入。
- 两端共享输入和画面，新接入的设备按比例预览完整终端，按键输入后接管远端尺寸。只有当前操作端的窗口调整会改变共享网格。查看[手机实测](../docs/screenshots/android-shared.png)可见同一进程先后收到两端命令。
- 主动关闭桌面标签会结束对应的持久会话，共享同一 Shell 的其他设备也会断开。移动标签或把分屏拖到其他窗口会保留会话。远端 Shell 正常退出后，自动关闭对应分屏或标签。网络异常保留重连入口。在恢复列表点行尾的 **···** 并确认结束远端会话后，其他客户端也会断开。主机或服务重启后原有进程无法恢复。

## 快捷键

在 `~/.config/pico/config.toml` 中设置快捷键。用 `+` 表示同时按下，用 `>` 表示依次按下，例如 `ctrl+b>c` 表示先按 `Ctrl+B`，松开后再按 `C`。保存后按 `Ctrl+B R` 或在猫脸菜单选择「重新加载配置」。重载失败时当前窗口保留原配置。支持的操作和出厂映射见 [keys.rs](src/keys.rs)。

| 按键 | 操作 |
| --- | --- |
| Alt+T 或 Ctrl+B C | 新建本地标签 |
| Ctrl+B G | 在窗口中央选择本地终端或已保存的主机，新建标签 |
| Ctrl+B N / P / 1–9 | 下一个、上一个或指定标签 |
| Ctrl+B W / H | 选择标签或从可见内容中选择路径 |
| Ctrl+B % / " | 左右或上下分屏 |
| Ctrl+B O / U / = | 切换、移动分屏或均分空间 |
| Ctrl+B Q / Shift+Q / M | 移到新标签、新窗口或已有标签 |
| Ctrl+B X | 关闭当前分屏 |
| Ctrl+B Ctrl+B | 向终端发送 Ctrl+B |
| Ctrl+Shift+C / V，macOS 也可用 ⌘C / ⌘V | 复制选区或粘贴 |
| Ctrl+Shift+加号 / 减号 / 0 | 临时调节或重置字号 |
| `Ctrl+,` 或 macOS 的 `⌘,` | 打开当前窗口的设置，也可从 macOS 菜单栏选择 **pico → 设置…** |

选择器默认选中本地终端，接着按保存顺序列出主机。输入名称、地址或用户名可模糊搜索。用方向键或 Tab 切换，回车打开，Esc 取消，也可以直接点击列表项。

```toml
[keys]
clear_defaults = false

[keys.normal]
"alt+j" = "new_tab"
"ctrl+b>z" = "next_tab"
"ctrl+b>1" = "goto_tab 1"
"ctrl+b>%" = "split_vertical"
'ctrl+b>"' = "split_horizontal"
"ctrl+b>ctrl+b" = 'send_text all \x02'
"alt+t" = "no_op"
```

默认保留出厂映射。`no_op` 取消指定键或整个前缀。将 `clear_defaults` 设为 `true` 可清空出厂快捷键，Lua 回调仍然有效。此时需要在 `[keys.normal]` 里自行绑定常用操作，如 `"ctrl+b>r" = "load_config_file"` 和 `"ctrl+b>g" = "new_tab_picker"`。反斜杠转义序列用 TOML 单引号保留原文。快捷键全局生效，不放在 `[[rules]]` 里。

配置、数据和状态按 XDG 规范分开存放。运行 `pico --help` 可以确认实际位置。

| 用途 | 默认路径 | 环境变量 |
| --- | --- | --- |
| 外观与快捷键 | ~/.config/pico/config.toml | XDG_CONFIG_HOME |
| 服务器与凭据引用 | ~/.local/share/pico/servers.json | XDG_DATA_HOME |
| 加密密码 | ~/.local/share/pico/credentials-v1.json | XDG_DATA_HOME |
| 标签布局、分组方式和侧栏宽度 | ~/.local/state/pico/tabs.json | XDG_STATE_HOME |
| 本机恢复记录 | ~/.local/state/pico/sessions.json | XDG_STATE_HOME |

可以将整个配置目录链接到自己的 dotfiles 仓库。服务器资料、密码和会话记录独立存放。使用 PICO_CONFIG_DIR 指定临时测试根目录时，三类文件都会留在该目录。

## 只读复制模式

先按 `Ctrl+B`，松开后按 `Esc`。当前分屏冻结为文本快照，右下角显示 NORMAL。程序继续运行，你的移动、搜索和选择操作都留在本机。按 `y` 复制选区后自动回到实时终端。NORMAL 下按 `i` 可直接返回，不复制，也不会把这个 `i` 发给终端。

| 按键 | 操作 |
| --- | --- |
| `h j k l`、方向键 | 左、下、上、右。可加次数，例如 `5k` |
| `w b e`、`W B E` | 按词或按空白分隔的片段移动 |
| `0 ^ $`、`gg G`、`12G` | 行首、首个非空字符、行尾、首行、末行、指定行 |
| `H M L`、`Ctrl+U/D`、`Ctrl+B/F` | 屏幕上中下、上下半页、上下整页 |
| `f F t T` 加字符 | 在当前行内向前或向后定位 |
| `/` 或 `?`，输入内容后按回车 | 向下或向上查找字面文本，`n` 和 `N` 切换匹配 |
| `v`、`V`、`Ctrl+V`、`o` | 字符、整行、矩形选区、交换选区端点 |
| `y`、`yy`、`yiw`、`yiW`、`y$` | 复制选区、当前行、单词、空白分隔的片段、到行尾 |
| `i`、`Esc`、`q`、`Ctrl+C` | NORMAL 下按 `i` 返回终端。`Esc` 先取消选区或搜索，普通模式下退出。`q` 或 `Ctrl+C` 退出 |

这是内置的 Vim 风格快捷键子集。快照包含当前画面和可用的滚动历史，最多保留 1,048,576 个单元格。宽字符按完整字形移动，复制跨行文本时会合并终端自动折行。清空出厂快捷键后，请在 `[keys.normal]` 里加上 `"ctrl+b>escape" = "copy_mode"`。

在同一份 TOML 中用 `[keys.copy]` 为复制模式配置单键映射。例如把 `H` 和 `L` 改成跳到本行首个非空字符和行尾。

```toml
[keys.copy]
H = "^"
L = "$"
```

复制模式映射仅在 NORMAL 和 VISUAL 命令里生效，区分大小写，只替换一层。上面的配置也支持 `vL` 和 `yL`，不会改写搜索文本、`f/F/t/T` 后的目标字符，也不影响 Shell 或 Neovim 收到的按键。退出复制模式后按 `Ctrl+B R` 重载配置。

## 桌面全局菜单

macOS 的 pico 菜单提供「设置…」。Shell 菜单按窗口、标签和分屏组织操作。

| 菜单项 | macOS 快捷键 | 操作 |
| --- | --- | --- |
| New OS Window / Close OS Window | `⇧⌘T` / `⇧⌘W` | 新建或关闭系统窗口 |
| New Tab / Close Tab | `⌘T` / `⌘W` | 新建本地标签或关闭当前标签及其中所有分屏 |
| New Window / Close Window | `⌘↩` / `⇧⌘D` | 在当前标签左右分屏或关闭当前分屏 |
| Reset | `⌥⌘R` | 重置当前分屏的本地显示、模式和滚动历史，保留进程和连接 |

Linux 通过会话总线为每个窗口单独导出 `com.canonical.dbusmenu`。X11 使用 AppMenu Registrar 和 KDE 窗口属性，Wayland 使用 KDE AppMenu 协议。菜单需要桌面面板支持，GNOME 默认面板不会显示它。左上角的猫脸菜单仍然可用。

## 窗口与本机设置

在猫脸菜单的「外观」中，终端字号、标签字号和边距可以用每行的减号和加号调整，也可以用上下键选中一行，再按左右键调整。

在「外观 → 安全区」里可以分别调整终端四边的留白。窗口外沿的安全区与终端边距相加。分隔线两侧各自以对应方向的安全区为最小间距，已有的终端边距和网格居中留白都算在内。分屏时网格在各自的窗格中居中，整行整列放不下的余量均分到两侧，只有一侧的最小间距不足时才偏移。上下分屏和嵌套分屏遵循同一规则。

步进缩放默认开启，调整窗口后按最接近的整行、整列对齐。全屏、平铺和最大化时使用所有可用空间。Wayland 由合成器管理外部窗口尺寸，pico 在阴影区域内调整可见窗口边缘。

「外观 → 边距跟随终端背景」默认开启。每个分屏独立取色。采样行的首尾底色相同时，按该颜色统计整行，避免中间的差异高亮影响四周留白。首尾颜色不同时，沿行取样。统计出的主色填充网格四周的空隙、终端边距和相邻安全区。

如果一行的首尾底色相同，且该色覆盖至少 90% 的单元格，这一行的底色会向左右延伸到分屏边缘。多行输入框逐行判断，文字和光标位置不变。光标、pico 选区、输入法和图片不参与取色。关闭后留白使用固定底色。

「外观 → 垂直同步」使用 `vsync` 控制。默认关闭，优先降低按键回显延迟。开启后 Linux 使用 Vulkan FIFO，macOS 启用 Metal 图层同步。关闭时 Linux 优先使用 MAILBOX，实际呈现节奏仍受驱动和桌面合成器影响。macOS 在未配置此选项时也可用环境变量 `PICO_METAL_VSYNC=1` 默认开启。

### 按主机和屏幕配置

编辑 `~/.config/pico/config.toml`，按 `Ctrl+B` 后再按 `R` 重载。首次运行时，若只有旧版的 `settings.json` 或 `local.conf`，pico 会一次性导入，原本的本机设置转为按当前主机名匹配的规则。创建 TOML 后只读取 TOML，格式错误时会报告错误。服务器仍独立存放，外观与快捷键共用这份 TOML。

```toml
font_size = 12.5
tab_font_size = 14
padding = 0
adaptive_background = true
step_resize = true
safe_area = { top = 0, right = 0, bottom = 0, left = 0 }

[[rules]]
when = { host = "laptop", screen = "main" }
font_size = 14.5
padding = 2

[[rules]]
when = { os = "macos", host = ["laptop", "office"], screen = "external" }
font_size = 13
vsync = true
```

- 全局外观项放在所有表头之前。每条规则使用 `when` 指定条件，其他行写需要覆盖的配置项。可配置 `font_size`、`fallback_font`、`tab_font_size`、`padding`、`adaptive_background`、`safe_area`、`border`、`step_resize`、`vsync` 和 `local_persistence`。
- 同一条规则的条件需全部满足。省略的条件不限，数组内任意值匹配即可。`host` 匹配本机短主机名，忽略大小写，与 SSH 目标无关。`os` 可选 `linux` 或 `macos`。
- `screen = "main"` 指内置屏，`"external"` 指外接屏，和主屏幕设置无关。macOS 使用系统的内置标记，Linux 将 eDP、LVDS、DSI 接口识别为内置屏。无法获得屏幕信息时仅匹配不限制屏幕的规则。Wayland 跨屏时，在窗口完全离开原屏幕后切换。
- 每个配置项从上到下取首条匹配且包含该项的规则，未覆盖的项使用全局值。`safe_area` 整体匹配，四边以逻辑像素为单位。将更具体的规则排在前面。
- `fallback_font = "Noto Sans CJK SC"` 指定终端正文的备用字体家族名，macOS 可用 `"PingFang SC"`。只有 JetBrains Mono NL 缺字且该字体有对应字形时才使用，未设置或未命中时保持系统原有的字体选择。可在 `[[rules]]` 中随主机、系统或屏幕设置。
- 在「外观 → 标签页布局」切换水平（默认）和垂直标签。垂直模式默认按主机分组，点击组名可折叠。拖动右边界以终端整列为单位调整宽度，松开保存。默认 22 列，可设 12–64 列，窄窗口会临时限制宽度。窗口外框保持不动。
- 右键标签选「重命名标签」可固定显示名称。切换分屏或程序更新标题都不会覆盖它。清空名称并按回车即可恢复最新的自动标题。水平和垂直布局均支持。
- 右键标签 →「移至分组」可选择已有分组或新建分组，并切换到自定义分组。水平标签可在右键菜单的「分组方式」切回按主机分组，垂直标签可使用侧栏底部的图层按钮。
- 右键组标题可重命名该组，按住右键拖动标题可调整组的顺序。按主机分组时只改侧栏显示名，服务器配置不变。自定义模式下可用左键或右键把标签拖到另一组。拖到组标题会追加到组尾，拖到组内标签可指定插入位置，也可右键选择「移至分组」。拖动时按 Esc 取消。
- 布局、宽度和分组方式只保存在本机的 `tabs.json`，不写入 `config.toml`，切换屏幕不改变这些状态。首次启动时会从旧配置的全局项及匹配的主机和系统规则导入，之后可删除旧配置中的这三项。显示名称、分组成员和排序保留在当前窗口，切换布局不会清空。它们不影响远程会话和分屏恢复组。
- 侧栏顶部的 `+` 左键打开本地标签，右键选择服务器。悬停在组名上显示组内的 `+`。侧栏和顶部标题会显示 Shell 通过 OSC 7 上报的目录，手动命名后只显示固定标题。
- 侧栏按程序名和终端标题匹配内置图标，支持 Neovim、Codex、Git、Cargo、htop、Yazi 等。显示的进度来自程序上报。
- `tab_font_size` 单独控制标签标题，范围为 9–18 逻辑像素，macOS 默认 12，Linux 默认 14。「外观」中每次调节 0.5，保存到对应规则。标签栏高度固定，临时缩放只调节终端正文。
- 每个窗口独立匹配。跨屏移动会保留临时缩放的增减量，复位键恢复当前屏幕的配置字号。菜单保存只更新该项所属的规则或全局值，编辑服务器不会改写 TOML。未指定字号时 Linux 为 12.5 pt，macOS 为 14 pt。

把文件或文件夹拖到指定分屏，会按顺序粘贴带 Shell 转义的本机绝对路径。不会读取文件内容、上传文件或自动发送回车。SSH 终端收到的仍是本机路径。含换行或控制字符的文件名会使整次拖放取消。

## 链接与剪贴板

将鼠标移到终端输出的 HTTP 或 HTTPS 网址上，指针会变成手形。单击交给系统默认浏览器打开，拖动仍然选择文本。终端自动折行的网址可以跨行点击。启用鼠标上报的程序（如 Neovim）自行处理点击。

当前聚焦且持有输入权的终端允许程序用 OSC 52 直接读写系统文本剪贴板，无需确认。远端程序也能读到密码等敏感文本。每次最多传输 512 KiB。

## 文件传输与图片

- 在本地 Shell、普通 SSH 或持久化 SSH 中使用 lrzsz。运行 `rz` 选择文件上传，运行 `sz 文件名` 选择保存位置。操作端显示进度并可取消，预览端不应答。
- `sz` 下载成功后，点击右上角的「打开目录」可在文件管理器中选中实际保存的文件。提示显示 6 秒，鼠标悬停时暂停倒计时。
- 每次传输一个小于 4 GiB 的普通文件，文件名使用 UTF-8。桌面接收时请选择尚不存在的文件名。
- 两个平台都支持系统输入法和 Kitty 图片直传。本地 `terminal-browser` 可通过 Kitty 文件传输模式（`t=f`）复用 RGBA 帧，省去整帧压缩和 Base64 传输。支持 0.11.1 省略默认图层和 0.13.4 显式指定 `z=0` 的两种写法。普通和持久化本地终端共用此功能，无需修改配置。
- 本机帧文件只对经过校验的浏览器进程开放。pico 核对前台进程、后台进程持有的终端、临时目录、文件所有权及内存映射。SSH 会话不能使用本机文件。旧版 Mac 本地持久化服务没有传递终端描述符，需要在会话结束并更新该服务后才能使用文件传输模式。
- 浏览器可以直接发送第一帧。即使跳过 Kitty 能力查询，pico 也会在首次接收时执行完整校验。macOS 上通过脚本启动时，会在前台进程组内核对实际持有终端的浏览器进程。桌面端按物理像素计算，单边最多 8192 像素，解码后每帧最多 64 MiB，可容纳 5120 × 2880 的 RGBA 画面。
- 排查空白画面时，可在本地用 `TERMINAL_BROWSER_FRAMES=file terminal-browser` 和 `TERMINAL_BROWSER_FRAMES=inline terminal-browser` 打开同一静态页面，对照文件传图与直传。两种方式都应显示地址栏和网页。连续滚动及调整窗口尺寸后，画面也应持续更新。

## 构建

### Nix 本地编译

在仓库根目录运行，支持 Linux x86_64 和 Apple Silicon macOS。两端使用同一个 flake，按 `flake.lock` 和 `desktop/Cargo.lock` 固定依赖。

```sh
nix build .#pico --max-jobs 1 --cores 2
./result/bin/pico --version
```

Linux 包含桌面入口和图标，Mac 还可直接打开 `result/Applications/pico.app`。Nix 产物依赖本机 Nix store。向其他设备分发时使用下面的独立打包流程。

- `nix build .#pico-crates -o result-crates` 可单独准备依赖源码。Nix 按 `desktop/Cargo.lock` 中的校验值逐个下载和缓存 crates.io 包。更新依赖时提交锁文件即可，无需维护整包哈希。只改变依赖关系时，已缓存的 crate 源码仍可复用。macOS 构建单独校验上游 libghostty 静态库归档。
- `nix build .#pico-deps -o result-deps` 可单独预编译 Cargo 依赖和仓库中的 GPUI。编译产物仍按整组缓存，依赖关系或 GPUI 源码变化时可能重编。只修改 pico、pico-core、服务端、资源或桌面版本号时复用这些编译产物。
- 直接构建 `pico` 会自动完成以上两步。需要在 Nix 垃圾回收后保留依赖源码和编译产物时，分别执行上述两条命令并保留两个结果链接。
- 新增需要参与构建的目录时，更新 `desktop/package.nix` 中的源文件集合。未跟踪的本地文件不会进入 Git flake。

### 独立安装包

macOS 需要 Rust 和 Xcode Command Line Tools。`bash desktop/build.sh` 会下载并校验与仓库版本一致的 libghostty-vt XCFramework。在 Apple Silicon Mac 上运行 `bash desktop/package.sh`，解开 `dist/pico-macos-aarch64.zip` 即得到独立的 `pico.app`，可拖进「应用程序」。该应用使用本地签名，未经 Apple 公证。

[Desktop packages](../.github/workflows/desktop.yml) 仅在手动触发时生成上述 macOS 应用与 `pico-linux-x86_64.tar.gz`，各含一份 SHA-256 校验文件，保留 30 天。Linux 用户解压后可在目录内运行 `./install.sh`。工作流不发布公开 Release。

### Linux 本机构建

在仓库根目录执行以下命令。第一个命令生成 `dist/pico`，第二个把程序和图标安装到当前用户目录，保留现有的默认终端。

```sh
bash desktop/build.sh
bash desktop/install.sh
pico --version
```

NixOS 构建脚本使用 [dev/flake.nix](dev/flake.nix) 提供的工具链。其他 glibc Linux 环境需要 Rust 2024 工具链、C 编译器、pkg-config、Fontconfig、FreeType、XKB、XCB、Wayland 和 Vulkan 开发库，运行时需要 Vulkan 驱动和 OpenSSH。保存密码需要支持加密会话的 Secret Service。NixOS 编译的二进制依赖这台机器上的 Nix 运行库，在其他发行版上请从源码构建。

```sh
cd desktop
nix develop "path:$PWD/dev" -c cargo test --locked -j 2
```

Linux 本机构建支持 glibc x86_64 和 aarch64。仓库附带两种架构的 libghostty-vt 1.1.0 静态库，可运行[重建脚本](native/rebuild-ghostty.sh)。PTY、进程和凭据处理在 [transport](src/transport) 下，UI 和 VT 适配层独立。
