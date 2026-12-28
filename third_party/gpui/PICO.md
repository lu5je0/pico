# GPUI in pico

The baseline is the gpui 0.2.2 crate from crates.io, SHA-256
`979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707`.
The original copyright notice and Apache 2.0 terms are included in this
directory and in the desktop packages.

The checkout includes the library sources, resources, build script, README and
normalized manifest. The examples, integration tests and their target entries
are omitted. Compare these files with the corresponding files in the crate
archive when updating.

- `src/window.rs` exposes `present_interactive` to draw and submit a pending
  frame between scheduled callbacks. The desktop terminal requests this only
  from the foreground executor after releasing its entity borrow. See
  `desktop/src/terminal/echo.rs` for rate limiting.
- On macOS, `src/window.rs` skips the one-second burst of identical frames
  after input. `src/platform/mac/metal_renderer.rs` lets Metal submit echoes
  between DisplayLink ticks. Set `PICO_METAL_VSYNC=1` before launch to restore
  layer synchronization for displays that exhibit tearing.
- `src/platform/linux/wayland/client.rs` waits for a keyboard map before
  handling modifiers and key codes on a newly attached seat.
- `src/window.rs` and `src/platform.rs` expose an optional constraint for
  interactive Wayland resizes. `src/platform/linux/wayland/window.rs` applies
  it to floating configure events and commits logical geometry excluding
  shadows on programmatic resizes. Test both paths at fractional scales.
- `src/taffy.rs` specifies the floating-point type for grid defaults.

- The macOS Metal shader has normalized indentation in two matrix literals.

For an upgrade, compare the patched files with the pinned source, check whether
upstream now provides equivalent APIs, then rebuild both desktop packages.
Test keyboard hotplug, typing latency, rapid output, tab switching and IME.
