# Carryon's copy of GPUI's Windows layer

`gpui_platform_windows` 0.3.0 as published on crates.io, from
[zed-industries/gpui](https://github.com/zed-industries/gpui), Apache-2.0 (see
`LICENSE-APACHE`), used through `[patch.crates-io]` in the workspace
`Cargo.toml`. It has one change, marked `Carryon`.

## The window keeps its own surface

`src/window.rs`: windows are created without `WS_EX_NOREDIRECTIONBITMAP`.

With that style a window has nothing but GPUI's last frame. Resizing shows the
new size before GPUI has drawn it, so whatever is behind the window shows
through the part not covered yet. Without it, that part is the window's own
black background. The cost is a window-sized surface (33 MB at 4K), and
see-through windows, which Carryon doesn't use.

Measured over 120 scripted resize steps: the background showed in strips of up
to 446 px before, and 8 px after. What is left is a sliver at the bottom border
on up to about half of the steps, while the window grows.

Tried and dropped:

- `GPUI_DISABLE_DIRECT_COMPOSITION`: no background at all, but the window
  flickered when restored and dragging it felt laggy.
  Neither shows in a screen recording or in the time a move takes.
- Drawing at once in `WM_SIZE`: no reliable difference.

## Updating

When GPUI moves on, `crates/carryon/tests/vendored_gpui.rs` fails. Replace this
folder with the new version, keep this file, and make the change again if
upstream still needs it.
