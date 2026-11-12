# windows-widget-kit

Small always-on-top desktop widgets for Windows, in Rust.

English | [简体中文](README.zh-CN.md)

<img src="docs/images/niuma-mini-en.png" height="160"> <img src="docs/images/niuma-panel-en.png" height="360">

## Why

A desktop clock or counter built with web tech carries a whole browser and often uses over 100 MB. Native toolkits give you blurry small text, stiff animation and flicker when the window resizes.

## What you get

- Small text rendered with the system's ClearType, as sharp as Windows itself
- A single exe that idles at about 15 MB
- Easing that matches GSAP, so prototype values carry over unchanged
- Flicker-free resizing, plus a tray icon, a single instance and start with Windows

## Start

```sh
cargo run --release -p hello
python tools/new.py my_clock
```

Windows only, one window per program. See the [developer guide](docs/开发手册.md) (in Chinese).
