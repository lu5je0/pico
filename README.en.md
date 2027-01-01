# pico

[简体中文](README.md) · **English**

pico is a native terminal for Linux (Wayland), macOS, and Android.

On the desktop, pico opens a local shell. Organize projects in tabs, run tests next to your editor, and pick up where you left off with your shells and pane layout intact.

[Download pico](https://github.com/lu5je0/pico/releases) · [Desktop guide](desktop/README.md) · [Android guide](docs/android.md) · [Lua API](LUA_API.md)

![Editing a Python script in Neovim, previewing its color palette, and running tests in adjacent pico panes](docs/screenshots/pico.gif)

## SSH and shared sessions

The built-in SSH client supports direct connections and connections through a single jump host. On the desktop, right-click **+** to choose a server. On Android, save a server under **Servers** and tap its name. Standard SSH connections work without pico-server.

To share a remote shell between your computer and phone, install [pico-server](server/README.md) from the client. For a connection through a jump host, the service runs only on that host. Save the same account, target, and jump host settings on both devices. Open **Restore sessions** to join a live session or resume a disconnected one. The remote shell resizes to the device you type on. The other device shows a scaled preview.

[Phone preview](docs/screenshots/mobile-preview.png) · [Taking control](docs/screenshots/mobile-active.png) · [Images and file transfers](docs/android.md#android-图片与文件传输)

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

## License

pico’s original code is licensed under the [GNU General Public License, version 3 only](LICENSE) (`GPL-3.0-only`). Third-party code, fonts, dictionaries, and other assets retain their respective licenses and copyright notices.
