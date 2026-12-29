# windows-widget-kit

基于 Win32、Direct2D 与 DirectWrite 的 Windows 置顶桌面小组件 Rust 工具包（crate `kit`）。

[English](README.md) | 简体中文

<img src="docs/images/niuma-mini-zh.png" height="160"> <img src="docs/images/niuma-panel-zh.png" height="360">

如果要做一个全天挂在桌面上的小巧时钟、倒计时、计数器或状态灯，用 Electron、Tauri 或 WebView2 会打包浏览器内核，常驻内存往往超过 100 MB。改用跨平台 Rust GUI 库虽能省去浏览器，但 11 至 13 px 小字多为灰度抗锯齿，放在其他软件旁显得发虚；手写动画曲线难以还原网页原型手感；透明无边框窗口逐帧改变尺寸容易闪烁；托盘图标、单实例、开机自启、显示器与 DPI 切换、锁屏处理和设置文件安全写入也需要大量底层胶水代码。

`kit` 针对这些问题逐项解决：

- 窗口默认优先使用 Direct3D 11 硬件加速，初始化失败自动回退到 WARP。在界面线程调用 `kit::renderer::set_hardware_acceleration(false)` 可指定软件渲染。见[硬件加速](docs/开发手册.md#硬件加速)。
- 小字清晰：读取显示器的彩色子像素 ClearType 设置，并排截图对比与 Chromium 及系统原生文字一致。
- 动效与缩放：缓动曲线与 GSAP 3.15.1 误差在 1e-9 以内，在 `hello/proto/index.html` 网页原型中调好的参数可直接照搬，自带 Pop、Shake、Pulse、Fade、Press 动效；窗口固定底边逐帧缩放不闪烁。
- 系统集成与测试：仅重绘变化区域，隐藏或锁屏时停止绘制；内置托盘菜单、单实例、开机自启、DPI 与显示器切换、输入法及原子设置写入；每帧为纯数据 `Scene`，无需窗口即可单元测试。

```bash
git clone https://github.com/Simohara/windows-widget-kit
cargo run --release -p hello
python tools/new.py my_clock
```

开发文档：[docs/开发手册.md](docs/开发手册.md)
