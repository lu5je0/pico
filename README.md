# pico

**English** · [简体中文](README.zh-CN.md)

pico is a native terminal for Linux, macOS, and Android.

On the desktop, pico opens a local shell. Organize projects in tabs, run tests next to your editor, and pick up where you left off with your shells and pane layout intact. On Android, connect to Termux to use the tools installed on your phone.

[Download pico](https://github.com/lu5je0/pico/releases) · [Desktop guide](desktop/README.md) · [Android guide](docs/android.md) · [Lua API](LUA_API.md)

![Editing a Python script in Neovim, previewing its color palette, and running tests in adjacent pico panes](docs/screenshots/pico.gif)

## Getting started

### Linux and macOS

Launch `pico` and click **+** to open a new local tab. Run `pico split right` in your local shell to open a pane in the same directory. To recreate the layout above, run `pico split down` in the new pane.

| Action | Default shortcut |
| --- | --- |
| Open a tab | `Alt+T` or `Ctrl+B` then `C` |
| Split left and right | `Ctrl+B` then `%` |
| Split top and bottom | `Ctrl+B` then `"` |
| Focus the next pane | `Ctrl+B` then `O` |

- **Resume a session.** [Local persistence](desktop/README.md#本地终端持久化) is on by default. Right-click a tab and choose **Hide and keep session** (隐藏并保留会话) to keep its programs running. Choose **Restore sessions → Restore group** (恢复会话 → 恢复整组) to bring back the pane layout, sizes, and focus. Clicking the close button ends the shell.
- **Customize your terminal.** Set [key bindings](desktop/README.md#快捷键) and [per-host or per-display preferences](desktop/README.md#按主机和屏幕配置) in `~/.config/pico/config.toml`. Use [Lua](LUA_API.md) to customize scrolling and pasting, or [control panes from the command line](desktop/README.md#在本地终端控制-pico).

### Android

Install Termux and open it once. In pico, open **Servers** (服务器), choose **⋮ → 本机 · Termux**, and follow the [local setup guide](docs/android.md#本机-termux) to configure access. Tap **+** to open another local tab or hold **+** to choose a connection. Tap **中/英** next to the space bar to toggle Wanxiang Pinyin.

## SSH and shared sessions

The built-in SSH client supports direct connections and connections through a single jump host. On the desktop, right-click **+** to choose a server. On Android, save a server under **Servers** and tap its name. Standard SSH connections work without pico-server.

To share a remote shell between your computer and phone, install [pico-server](server/README.md) from the client. For a connection through a jump host, the service runs only on that host. Save the same account, target, and jump host settings on both devices. Open **Restore sessions** to join a live session or resume a disconnected one. The remote shell resizes to the device you type on. The other device shows a scaled preview.

[Phone preview](docs/screenshots/mobile-preview.png) · [Taking control](docs/screenshots/mobile-active.png) · [Images and file transfers](docs/android.md#android-图片与文件传输)

## Clipboard and SSH access

**Clipboard access.** Programs in the active terminal can read and write clipboard text through OSC 52 without prompting. This includes remote programs, which can read passwords or verification codes you just copied. Only use this feature in sessions you trust. Background tabs and devices previewing a shared session have no clipboard access.

**Jump hosts.** When you start a persistent session through a jump host, that host can read the saved password for the target. Use only trusted jump hosts. Disable persistence for the target to use standard SSH forwarding. Verify the host fingerprint on your first connection.

## Kitty multiple cursors

The desktop and Android terminals support the Kitty multiple cursor protocol. The editor sets the position, shape, and color of each extra cursor and keeps edits in sync. Run this in a shell to see a block, a bar, an underline, and a cursor that follows the primary cursor’s style. The extra cursors disappear after two seconds.

```sh
printf '\033[>1;2:1:2 q\033[>2;2:1:5 q\033[>3;2:1:8 q\033[>29;2:1:11 q'
sleep 2
printf '\033[>0;4 q'
```

## Development

Run these commands from the repository root. Before building for Android, [set up the NDK and Rust targets](android/README.md#构建). Builds produce local artifacts. Installation and publishing are separate steps.

```sh
bash desktop/build.sh
nix develop ./tools/android -c bash tools/build.sh --max-workers=2 :android:assembleRelease
python3 -B tools/check-artifacts.py
```

- [Architecture and maintenance](docs/architecture.md) covers module boundaries, shared assets, compatibility, and tests.
- [Release guide](docs/releasing.md) covers Android signing, static updates, independent model releases, and regression testing.
- [Server](server/) contains the persistence service, protocol documentation, binaries for both architectures, and tests.
