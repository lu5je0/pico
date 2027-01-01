# Pico 桌面端 Lua API

[条件匹配](#条件匹配) · [快捷键](#快捷键) · [滚轮速度](#滚轮速度) · [粘贴](#粘贴) · [分屏](#分屏) · [剪贴板](#剪贴板) · [文件与图片](#文件与图片) · [程序状态](#程序状态) · [日志](#日志)

## 运行环境

| 项目 | 说明 |
| --- | --- |
| 平台 | Linux 和 macOS 桌面端，内置 LuaJIT。 |
| 模块 | `require("pico")` 返回公共 API 表。 |
| 入口 | 配置目录下的 `init.lua`，默认路径为 `~/.config/pico/init.lua`。入口不存在时不启动 Lua。 |
| 模块搜索路径 | 相对于配置目录的 `lua/?.lua` 和 `lua/?/init.lua`。 |
| 作用域 | 每个窗口拥有独立的 Lua 环境。重载配置会重新加载当前窗口的脚本和模块。 |
| 执行上下文 | 脚本以本机当前用户身份运行。回调在界面线程执行，耗时操作会阻塞界面。 |

## 条件匹配

`pico.keymap.set`、`pico.scroll.set_speed` 和 `pico.paste.set_handler` 只在配置加载时注册。三个接口的可选参数 `opts.when` 均为同步函数 `when(pane)`。省略时无条件匹配。条件返回 `false` 或 `nil` 时跳过该规则，其他值表示匹配。

- 仅在对应输入事件发生时判断条件。空闲、终端输出、程序状态变更和界面重绘均不触发判断。没有定时轮询。
- 同一按键、滚轮或粘贴各自按注册顺序从后向前检查，第一条匹配的规则生效。匹配与执行共用该次事件的分屏快照。
- 条件只查询分屏信息，不能读取剪贴板或请求输入。条件或处理器报错时停止本次处理并提示错误，不再尝试其他规则。
- 条件不要求程序上报状态。`pane:app()`、`pane:is_ssh()` 等查询都读取当前分屏的内存状态。

## 快捷键

`pico.keymap.set(key, callback, opts)` 在配置加载时注册快捷键。返回值为空。

| 参数 | 类型 | 含义 |
| --- | --- | --- |
| `key` | string | 单个按键组合，采用[桌面快捷键](desktop/README.md#快捷键)的按键名称。 |
| `callback` | function | 调用签名为 `callback(pane)`，接收当前分屏。 |
| `opts` | table，可选 | 仅支持 `when` 和 `desc`。 |
| `opts.when` | function，可选 | 仅在对应按键触发时判断，见[条件匹配](#条件匹配)。 |
| `opts.desc` | string，可选 | 快捷键说明，不参与匹配。 |

菜单、复制模式和已开始的组合键优先。同一按键只调用最后注册且匹配的 Lua 回调。每次回调最多请求一次输入或粘贴操作。

| 回调结果 | 按键处理 |
| --- | --- |
| 返回 `pico.pass` | 继续匹配 `[keys.normal]` 和常规输入流程，跳过其余 Lua 绑定及本次回调请求的操作。 |
| 其他返回值或无返回值 | 消耗按键。有操作请求时执行该操作。 |

## 滚轮速度

`pico.scroll.set_speed(multiplier, opts)` 注册离散纵向滚轮的倍率。返回值为空。

| 参数 | 类型 | 含义 |
| --- | --- | --- |
| `multiplier` | number | 范围为 `0 < multiplier <= 80`。未匹配时倍率为 1。 |
| `opts.when` | function，可选 | 仅在滚轮事件到达时判断，见[条件匹配](#条件匹配)。 |

只有可改变终端滚动或鼠标上报的离散滚轮事件才判断条件。未注册规则或仅有固定倍率时，滚动不进入 Lua。重载后的规则从下一次滚轮事件生效。程序接管鼠标时，倍率作用于每格滚轮发送的鼠标事件数。未接管时，倍率作用于终端滚动行数。小数部分累积到后续滚动。像素滚动、复制模式、字号缩放和菜单列表不受影响。

## 粘贴

`pico.paste.set_handler(callback, opts)` 注册剪贴板粘贴处理器。返回值为空。

| 参数 | 类型 | 含义 |
| --- | --- | --- |
| `callback` | function | 调用签名为 `callback(pane, clipboard)`。第二个参数提供[剪贴板](#剪贴板)接口。 |
| `opts.when` | function，可选 | 仅在发起粘贴请求时判断，见[条件匹配](#条件匹配)。 |

终端的粘贴动作、由终端处理的鼠标粘贴及 `pane:paste_clipboard()` 共用此入口。Linux 中键粘贴时，回调读取主选区（Primary Selection），其他粘贴请求读取系统剪贴板。程序接管的鼠标点击仍按鼠标事件发送。普通按键不会自动变成粘贴请求。

没有匹配的处理器，或处理器显式返回 `pico.pass` 时，执行原生粘贴，忽略处理器请求的操作。原生粘贴在程序启用 DEC 5522 时发送粘贴事件，否则插入剪贴板文本。其他返回值或无返回值表示已处理。每次处理器调用最多请求一次操作。

## 分屏

`pane` 提供回调触发时的分屏信息。查询方法可用于 `when`、按键、粘贴和程序状态回调。

| 方法 | 返回值 |
| --- | --- |
| `pane:id()` | 当前分屏的数字标识。 |
| `pane:title()` | 分屏标题。 |
| `pane:app()` | 当前程序根记录的 `app`，无根记录时为 `nil`。 |
| `pane:mouse_tracking()` | 当前程序是否接管鼠标事件。 |
| `pane:alternate_screen()` | 是否启用备用屏幕。 |
| `pane:bracketed_paste()` | 是否启用括号粘贴。 |
| `pane:program()` | 当前程序的根记录，未上报或已清除时为 `nil`。 |
| `pane:hostname()` | 直接 SSH 目标的主机地址。没有该信息时为 `nil`。 |
| `pane:is_ssh()` | 分屏是否属于 SSH 或复用连接。手动在本地 Shell 中执行 `ssh` 不改变分屏类型。 |
| `pane:is_persistent()` | 是否已有持久会话标识。 |
| `pane:paste_events()` | 前台程序是否开启了 DEC 5522 粘贴事件。 |

以下操作使用当前按键或粘贴回调的 `pane`。异步文件准备的完成回调仅允许调用原分屏的 `pane:paste(text)`。

| 方法 | 行为 |
| --- | --- |
| `pane:paste_clipboard()` | 仅按键回调可用。触发统一粘贴流程，粘贴处理器内不可递归调用。 |
| `pane:paste(text)` | 直接插入文本，不触发粘贴处理器。移除 ESC 并规范 CRLF。多行文本要求前台程序开启括号粘贴。 |
| `pane:send_text(text)` | 直接发送字符串的字节，不添加括号粘贴标记。 |
| `pane:send_key(key)` | 按当前终端键盘模式编码并发送一个按键。 |
| `pane:paste_image()` | 向支持粘贴事件的程序发送图片 MIME 通知，程序再通过 OSC 5522 请求图片。 |
| `pane:prepare_files(complete, options)` | 异步准备图片或文件，完成后调用 `complete(paths)`。 |

## 剪贴板

`pico.clipboard` 仅在按键和粘贴回调内可用。粘贴处理器收到的 `clipboard` 可用 `clipboard:text()` 等方法访问。第一次读取时取得本机剪贴板快照。由 `pane:paste_clipboard()` 连接的按键和粘贴回调共享一份快照，处理器返回 `pico.pass` 时原生粘贴也复用该快照。文件准备完成后，原快照已失效。

| 函数 | 返回值或行为 |
| --- | --- |
| `pico.clipboard.has_text()` | 是否有文本。 |
| `pico.clipboard.text()` | 文本字符串或 `nil`。 |
| `pico.clipboard.has_files()` | 是否有原生文件列表，包括 Finder 复制的文件。 |
| `pico.clipboard.has_image()` | 是否有图片数据。复制图片文件和复制图片内容是两种不同操作。 |
| `pico.clipboard.mime_types()` | 当前识别到的 MIME 类型数组，最多一项。无法识别时返回空表。 |
| `pico.clipboard.paste_image()` | 等同于当前分屏的 `pane:paste_image()`。需要剪贴板中有图片且程序已开启粘贴事件。 |

## 文件与图片

`pane:prepare_files(complete, options)` 从剪贴板快照异步准备图片或文件路径。文件列表一次支持 1 至 64 个文件。

| 参数 | 类型 | 含义 |
| --- | --- | --- |
| `complete` | function | 成功时调用 `complete(paths)`。`paths` 为已按 Shell 规则引用的路径字符串。完成回调必须调用一次原分屏的 `pane:paste(text)`，文本不得包含控制字符。 |
| `options` | table，可选 | 仅支持 `image_filter`。 |
| `options.image_filter` | function，可选 | 按键或粘贴回调期间调用 `image_filter(mime)`。只处理剪贴板图片数据，跳过普通文件列表。返回 `nil` 表示保留原图，返回表表示转换图片。 |

转换表包含两个必填字段。Pico 在本机后台执行转换，检查退出状态和输出图片类型。转换失败时报告错误并停止粘贴。

| 字段 | 类型 | 含义 |
| --- | --- | --- |
| `mime` | string | 输出位图的 MIME 类型。 |
| `command` | string[] | 第一项为本机可执行文件的绝对路径。`{input}` 和 `{output}` 各占一个独立参数。 |

| 使用场景 | 路径来源 |
| --- | --- |
| 本地终端 | 普通文件使用原路径。剪贴板图片写入本机私有临时目录。 |
| Pico 管理的 SSH、交互式 `pico ssh` 及复用其连接的分屏 | 通过当前连接的 SFTP v3 通道上传到最终主机的 `/tmp/pico-…`。远端需启用 SFTP，持久化跳板需运行 pico-server 1.3.13 或更高版本。上传的文件用完后可自行删除。 |
| 本地 Shell 中手动执行普通 `ssh` | Pico 没有可复用的 SSH 连接，路径按本机处理，远端程序通常无法访问。 |

取消、传输失败或完成时连接、前台程序名与发起时不符，均不会插入路径。粘贴不会自动发送回车。

## 程序状态

`pico.on("program_changed", callback)` 在配置加载时注册程序状态监听器。当前仅支持 `program_changed` 事件。返回值为空。

每个分屏独立跟踪 OSC 7501 根记录。根记录变化时调用 `callback(pane, program)`。回调可以查询分屏信息，不能读取剪贴板或发送输入。`program` 与 `pane:program()` 的内容相同，记录清除时两者均为 `nil`。

| 字段 | 含义 |
| --- | --- |
| `id` | 根记录的标识为空字符串。 |
| `app` | 程序上报的名称，可通过 `pane:app()` 读取。 |
| `state` | `idle`、`working`、`done`、`blocked` 或 `error`。 |
| `kind` | `permission`、`question`、`auth` 或 `nil`。 |
| `progress` | 0 至 100 的整数，未提供时为 `nil`。 |
| `title`、`message` | 程序上报的标题和消息。 |

子记录的变化不影响根记录。程序状态由终端内的程序自行上报，不能用于身份验证。

## 日志

`pico.log(...)` 是 Lua `print` 的别名，参数和输出行为与 `print` 相同。
