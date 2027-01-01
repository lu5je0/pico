# GPUI in pico

The baseline is the gpui 0.2.2 crate from crates.io, SHA-256
`979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707`.
The original copyright notice and Apache 2.0 terms are included in this
directory and in the desktop packages.

The checkout includes the library sources, resources, build script, README and
normalized manifest. The examples, integration tests and their target entries
are omitted. Compare these files with the corresponding files in the crate
archive when updating.

- Linux `Window::set_app_menu` associates an exported DBusMenu with the
  window via X11 KDE properties or KWin's Wayland appmenu protocol. The
  desktop app owns the D-Bus connection and X11 registrar subscription.
- macOS menu key equivalents map Enter to AppKit's carriage return.
- On macOS, leaving `CursorStyle::None` clears the AppKit hide request even
  when a wheel or button event restores the same cursor without motion.
- On Linux, a focus change publishes the incoming input handler's caret in
  the same frame. Deferred updates skip the outgoing handler. Wayland treats
  an empty preedit as the end of composition so it can accept the new caret.
  Each Wayland window tracks its caret even while input is disabled. Every
  text-input-v3 enable republishes it before commit, including when the
  caret stayed still. Run `python3 desktop/tests/ime_wayland.py path/to/pico`
  on a Wayland desktop to check the requests.
- On Linux Wayland, `Window::show_drag_cursor` gives the compositor a
  scaled preview for the active pointer grab. The subscription scopes it
  to the drag and restores the requested pointer style on release.
- Native file copies retain their OS type (Finder paths or text/uri-list)
  so a pasted text string cannot be mistaken for a file upload.
- Linux clipboard backends export image bytes with their actual MIME type
  on X11 and Wayland. This lets other applications consume images written by
  terminal programs. OSC 5522 parsing remains in libghostty.
- `src/window.rs` exposes `present_interactive` to draw and submit a pending
  frame between scheduled callbacks. Input echoes and image updates
  request this on the foreground executor after releasing the entity borrow. See
  `desktop/src/terminal/echo.rs` for rate limiting.
- The window keeps a bounded cache of glyph atlas tiles. Only permanent
  font tiles are eligible. Scene replay records consecutive glyphs as ranges,
  preserving element boundaries and the original order. GPU batches use
  draw order and texture index, and skip sorting already ordered sprites.
- On Linux and macOS, `src/window.rs` skips the one-second burst of identical frames
  after input. Explicit frame requests and animations still run.
- `Window::set_vsync` selects Block or Recent on Linux Blade surfaces and
  changes CAMetalLayer display synchronization on macOS. The app sets the
  preference at window creation and when the user changes it.
- `src/platform/blade/shaders.wgsl` clips quads and shadows to the enclosing
  pixel bounds of the content mask before rasterization. This keeps the
  cost of the desktop's masked window decorations proportional to their area.
- `RenderImage::updated_frame` records the changed rows of a single-frame
  replacement. Blade reuses one retired tile until the next submission and
  uploads just those rows when the resident image ID matches. Test skipped
  frames, alpha changes and adjacent images sharing an atlas.
- `src/platform/linux/wayland/client.rs` waits for a keyboard map before
  handling modifiers and key codes on a newly attached seat.
- `src/window.rs` and `src/platform.rs` expose an optional constraint for
  interactive Wayland resizes. `src/platform/linux/wayland/window.rs` applies
  it to floating configure events and commits logical geometry excluding
  shadows on programmatic resizes. Test both paths at fractional scales.
- `src/taffy.rs` specifies the floating-point type for grid defaults.

- The macOS Metal shader has normalized indentation in two matrix literals.

- Android embeds the scene through `src/android.rs`. The host owns EGL, fonts,
  window lifecycle and input. Rebuild both Android JNI libraries with
  `bash tools/build-gpui.sh` after changing scene layout or batching.

- `Window::display_is_builtin` distinguishes internal panels from external
  outputs on macOS, Wayland and X11. Check same-scale moves as well as
  changes in scale. On Wayland the selected output must be dropped on Leave.

For an upgrade, compare the patched files with the pinned source, check whether
upstream now provides equivalent APIs, then rebuild both desktop packages.
Test keyboard hotplug, typing latency, rapid output, tab switching and IME.
