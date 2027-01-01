# pico

**English** · [简体中文](README.zh-CN.md)

**A blazing-fast, lightweight, and extensible GPU-accelerated terminal.**

pico runs natively on Linux, macOS, and Android. The desktop app uses Rust and GPUI. All three platforms share the same libghostty-vt terminal core.

[Download pico](https://github.com/lu5je0/pico/releases) · [Desktop guide](desktop/README.md) · [Android guide](docs/android.md) · [Lua API](LUA_API.md)

![Editing a Python script in Neovim, previewing its color palette, and running tests in adjacent pico panes](docs/screenshots/pico.gif)

## Features

- **High-performance rendering** — GPU acceleration, SIMD, incremental redraws, and scroll reuse keep throughput high and input latency low. [Benchmarks →](docs/performance/README.md)
- **Kitty protocols** — View images inline with the Kitty graphics protocol. The desktop app also supports Kitty keyboard, clipboard, and desktop notification protocols.
- **Native file transfers** — Built-in ZMODEM support lets you run `rz` to select a file to upload or `sz filename` to download one.
- **Lua extensions** — Customize the desktop terminal with Lua.
- **Tabs and splits** — Organize projects in tabs, split panes horizontally or vertically, zoom into a pane, and restore your workspace.
- **Built-in SSH** — Connect through a jump host, keep sessions running, and share them across devices.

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
