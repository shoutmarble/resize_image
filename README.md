# wasmffmpeg

<p align="center">
  <img src="crates/gui/assets/icons/icon_128.png" width="128" alt="wasmffmpeg icon">
</p>

![wasmffmpeg main window](docs/screenshot.png)

Desktop media converter built with Rust, [iced](https://iced.rs) 0.14 and
FFmpeg. Converts and resizes images (JPEG, PNG, WebP, AVIF) and videos
(MP4 H.264/AV1, WebM VP9/AV1), one file or in bulk. Everything is scaled to
fit inside **1920×1080** (configurable) while preserving aspect ratio;
upscaling is off by default.

Drag & drop files anywhere onto the window (or use the file dialog) and
conversion starts immediately. Outputs land next to each input file — or in
your chosen folder — and are named
`RS-yyyy-MM-dd--HH-mm-ss-<first 7 chars of the original name>.<ext>`
(`RS` = resized), never overwriting anything. Output folder, default
formats, size preset and the upscale flag persist between restarts.

## Requirements

- Rust 1.98+ (`rustup`)
- FFmpeg 6+ on PATH: `sudo apt install ffmpeg`

## Run

```bash
cargo run -p wasmffmpeg-gui
# starts hidden in the system tray (default)
cargo run -p wasmffmpeg-gui -- --show
# opens the main window immediately
```

By default the app stays running as a tray service:

- Launching it keeps the process in the tray with no taskbar/dock window.
- Copy images/videos in COSMIC Files (`Ctrl+C`), then left-click the tray icon to resize them with the saved GUI defaults. The full window stays hidden.
- Right-click the tray icon for **Resize Copied Files**, **Size**, **Allow upscale**, **Images →**, **Videos →**, **Output folder**, **Open GUI / Settings**, and **Quit**. Tray changes write `~/.config/wasmffmpeg/settings.json` immediately and update the open GUI.
- Closing or minimizing the window hides it back to the tray; conversions keep running.
- Launching a second copy focuses the existing instance instead of starting another.
- `wasmffmpeg-gui --resize-files photo.png clip.mp4` runs the same automatic resize and notification flow from a terminal.

Tray quick-resize uses the same persisted defaults as the GUI
(`~/.config/wasmffmpeg/settings.json`): size preset, upscale, image/video
formats, and output folder. In the GUI, **Output folder…** chooses a
destination and **Same folder** saves next to each source file.

On COSMIC Wayland, a hidden process can read the clipboard only when
data-control is enabled:

```bash
# ~/.config/environment.d/99-cosmic-data-control.conf
COSMIC_DATA_CONTROL_ENABLED=1
```

Log out and back in after setting that. The app also tries the XWayland
clipboard, which works when the GUI is running on the X11 backend.

If the desktop has no system tray (no StatusNotifierItem watcher on Linux),
the window opens normally and closing it exits.

`--hidden` is the default. `--help` lists the flags.

> **Linux / Wayland note:** winit (iced's windowing library) does not
> implement file drag & drop on Wayland yet
> ([winit#1881](https://github.com/rust-windowing/winit/issues/1881),
> [iced#2538](https://github.com/iced-rs/iced/issues/2538)). On Wayland
> sessions with XWayland available, the app therefore starts on the X11
> backend automatically so dropping files works. Set
> `WASMFFMPEG_NATIVE_WAYLAND=1` to run on native Wayland instead (the
> "Add files" dialog works everywhere).
>
> The tray icon uses the freedesktop StatusNotifierItem protocol over
> D-Bus (`ksni`), which is what Pop!_OS COSMIC and other Wayland panels
> implement. No GTK/AppIndicator or X11 embed tray is required.

### Autostart (optional)

Desktop autostart (starts hidden in the tray):

```ini
# ~/.config/autostart/wasmffmpeg.desktop
[Desktop Entry]
Type=Application
Name=wasmffmpeg
Comment=Media converter
Exec=wasmffmpeg-gui --hidden
Icon=wasmffmpeg
Terminal=false
Categories=AudioVideo;
```

systemd user service (optional):

```ini
# ~/.config/systemd/user/wasmffmpeg.service
[Unit]
Description=wasmffmpeg media converter
After=graphical-session.target
PartOf=graphical-session.target

[Service]
ExecStart=%h/.local/bin/wasmffmpeg-gui --hidden
Restart=on-failure

[Install]
WantedBy=graphical-session.target
```

```bash
systemctl --user enable --now wasmffmpeg.service
```

## Build a release binary

```bash
cargo build --release -p wasmffmpeg-gui
# → target/release/wasmffmpeg-gui  (LTO-optimized, ~15 MB)
```

Prebuilt binaries for tagged versions are attached to
[GitHub Releases](https://github.com/shoutmarble/resize_image/releases).

## Test

```bash
cargo test --workspace
```

(Integration tests use the system ffmpeg and skip automatically when it is
not installed.)

## Layout

- `crates/core` — pure Rust conversion logic: media types, format catalog,
  aspect-ratio resize math, ffmpeg argument builder, progress parsing,
  output name generation. No I/O; compiles to `wasm32-unknown-unknown`
  (`cargo check -p wasmffmpeg-core --target wasm32-unknown-unknown`).
- `crates/gui` — iced 0.14 app plus the native backend that runs the
  system `ffmpeg`/`ffprobe` subprocesses.

## WebAssembly (phase 2)

The core is already wasm-safe. The browser version will reuse every
conversion command built by `wasmffmpeg-core` and execute them with
[ffmpeg.wasm](https://github.com/ffmpegwasm/ffmpeg.wasm)
(`@ffmpeg/ffmpeg` 0.12 + `@ffmpeg/core-mt`) through a small wasm-bindgen
JS glue layer, behind `cfg(target_arch = "wasm32")` in `crates/gui/src/backend/`.
Serving the multithreaded core requires COOP/COEP response headers.
