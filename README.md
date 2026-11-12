# widget-kit

Windows 桌面置顶小组件的 Rust 工具包：Win32 + Direct2D/DirectWrite（WARP），系统 ClearType 小字，GSAP 曲线动效，固定底边伸缩。

- `kit/`：库。动效、绘制清单、渲染器、窗口壳、平台工具。
- `hello/`：最小可运行模板和网页原型。
- 开发说明：[docs/开发手册.md](docs/开发手册.md)。

```sh
sh tools/check.sh
cargo build --release -p hello
python tools/new.py my_clock
```

第一个应用：`niuma`（牛马鼓励器）仓库，以 submodule 引用本仓库。
