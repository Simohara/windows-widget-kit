# windows-widget-kit

A Win32, Direct2D, and DirectWrite Rust toolkit (crate `kit`) for always-on-top Windows desktop widgets.

English | [简体中文](README.zh-CN.md)

<img src="docs/images/niuma-mini-en.png" height="160"> <img src="docs/images/niuma-panel-en.png" height="360">

Suppose you want a small clock, countdown, counter, or status light open on the desktop all day. Electron, Tauri, or WebView2 ship a browser engine and often take 100 MB or more. Cross-platform Rust GUI toolkits draw 11 to 13 px text with grayscale anti-aliasing that looks blurry next to other apps, hand-ported animation curves miss the web prototype, resizing a transparent borderless window every frame flickers, and tray icon, single instance, autostart, DPI/monitor changes, lock screen, and safe settings files are tedious plumbing.

How `kit` solves each part:

- Rendering. Windows prefer Direct3D 11 hardware acceleration and fall back to WARP on initialization failure. Call `kit::renderer::set_hardware_acceleration(false)` on the UI thread to force software rendering. See the [rendering guide](docs/开发手册.md#硬件加速).
- Small text: uses the monitor's colour sub-pixel ClearType settings, matching Chromium and Windows side by side.
- Motion: easing matches GSAP 3.15.1 within 1e-9 so values from `hello/proto/index.html` carry over, with Pop, Shake, Pulse, Fade, and Press effects. Bottom-fixed per-frame window resizing does not flicker.
- Plumbing: redraws only changes, stops when hidden or locked, and builds in tray menu, single instance, autostart, DPI/monitor handling, IME, atomic settings writes, and plain-data `Scene` frames for windowless unit tests.

```bash
git clone https://github.com/Simohara/windows-widget-kit
cargo run --release -p hello
python tools/new.py my_clock
```

Manual: [docs/开发手册.md](docs/开发手册.md) (in Chinese).
