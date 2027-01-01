# Why this copy is here

This is `gpui_renderer_wgpu` 0.3.0 from crates.io (Apache-2.0, see `LICENSE-APACHE`), which
draws GPUI's windows on Linux. macOS and Windows do not use it.

One thing is changed: `impl Drop for WgpuRenderer` in `src/wgpu_renderer.rs`. GPUI keeps the
graphics device, and the drivers it loaded, until the program ends. Duckify plays on without
a window, so the last window now takes them with it, and the next one makes them again.
The benchmark is left out too.

When `gpui` is updated, copy the new version here and add the same `Drop`, or delete this
folder and `[patch.crates-io]` in the main `Cargo.toml` if GPUI does this by itself by then.
