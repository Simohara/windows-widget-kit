# windows-widget-kit

用 Rust 写 Windows 桌面置顶小组件。

[English](README.md) | 简体中文

<img src="docs/images/niuma-mini-zh.png" height="160"> <img src="docs/images/niuma-panel-zh.png" height="360">

## 解决什么

想做个桌面小时钟或计数器，用网页技术要背一个浏览器，动辄上百 MB；换原生界面库，小字发虚，动画生硬，窗口一伸缩就闪。

## 优点

- 小字用系统 ClearType 渲染，和 Windows 自带界面一样清晰
- 单个 exe，常驻内存十几 MB
- 缓动曲线与 GSAP 一致，网页原型的参数直接搬过来
- 伸缩不闪，托盘、单实例、开机自启都已内置

## 上手

```sh
cargo run --release -p hello
python tools/new.py my_clock
```

只支持 Windows，一个程序一个窗口。详见[开发手册](docs/开发手册.md)。
