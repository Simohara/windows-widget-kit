<div align="center">

# windows-widget-kit

**用 Rust 做 Windows 桌面置顶小组件。字和系统一样清晰，动效手感照搬 GSAP，常驻只占十几 MB。**

[English](README.md) | 简体中文

<img src="docs/images/niuma-mini-zh.png" height="190" alt="牛马鼓励器迷你视图">　<img src="docs/images/niuma-panel-zh.png" height="420" alt="牛马鼓励器面板">

<sub>用这个工具包做的「牛马鼓励器」：按秒显示今天挣了多少。迷你视图和面板之间是一张卡片连续变形，底边纹丝不动。</sub>

</div>

## 它解决什么痛点

想在桌面上挂个小东西：时钟、倒计时、构建状态灯、"今天挣了多少钱"。真动手才发现，难的恰恰是"小"：

- **300×150 的小窗口，背着一整个浏览器。** Electron、Tauri、WebView2 都要起一个网页引擎，一个整天开着的小组件动辄占 100 MB 以上。
- **小字发虚。** 跨平台的 Rust 界面库大多用灰阶抗锯齿画字，11–13 px 的字放在屏幕上，比别的程序都糊。
- **动画手感廉价。** 在网页原型里调好的缓动，手抄到原生代码里，怎么都不是那个味道。
- **透明无边框窗口一伸缩就闪。** 每帧改窗口大小，边缘跳动、闪白。
- **杂活比组件本身还费事。** 托盘图标、只开一个、开机自启、DPI 变化、多显示器、锁屏、崩溃也不坏的设置文件……

windows-widget-kit 把这些一次性解决掉，你的组件只管做自己的事。

## 优点

| | |
|---|---|
| 🔍 **字和系统一样清晰** | Direct2D + DirectWrite，读取显示器自己的 ClearType 参数，彩色子像素渲染。并排截图和 Chromium、和 Windows 自带界面一致。 |
| 🪶 **轻** | 没有网页引擎，不用装运行库，就一个 exe：`hello` 示例 255 KB。牛马鼓励器在任务管理器里占 13–17 MB，打包后的发布版 353 KB。 |
| 🎞️ **动效和 GSAP 一模一样** | GSAP 3.15.1 的缓动全家（power、back、elastic、bounce、expo……），外加补间、时间线、stagger。用真 GSAP 生成的数据做测试，误差小于 1e-9。网页原型里调好的数，原样搬过来就行。 |
| ✨ **现成的效果** | 弹出、抖动、脉冲、淡入淡出、按下回弹（`Pop`、`Shake`、`Pulse`、`Fade`、`Press`），一行代码用上。 |
| 📐 **伸缩不闪** | 底边固定、窗口每帧改大小，靠 DirectComposition 翻转交换链做到不闪不跳。 |
| 🔋 **闲着就安静** | 只重画变了的部分；常驻动画按显示器刷新率出帧；窗口隐藏或锁屏时停止绘制。 |
| 🧰 **杂活都包了** | 托盘图标和菜单、单实例（再开一次会唤出已有窗口）、开机自启、DPI 和显示器变化、按工作区摆放、输入法、设置文件原子写入、小巧的 JSON 读取器。 |
| 🧪 **界面能写单元测试** | 每一帧都是普通数据（`Scene`），不开窗口就能测"屏幕上有什么、动画走到哪"。 |

## 三步跑起来

需要 Windows、Rust MSVC 工具链（1.88+）、Python 3.11+。

```sh
git clone https://github.com/Simohara/windows-widget-kit
cd windows-widget-kit
cargo run --release -p hello
```

<img src="docs/images/hello.png" height="150" alt="hello 示例">

一个带按钮的小时钟，每点一下换一种效果：弹出、抖动、脉冲、停止、淡隐。点 × 或从托盘退出。

照着模板起一个自己的：

```sh
python tools/new.py my_clock        # 复制 hello、改名、加入 workspace
cargo run --release -p my_clock
```

## 写起来是什么样

你只描述每一帧要画什么，绘制、和上一帧比对、窗口管理都交给工具包。下面节选自 [`hello/src/main.rs`](hello/src/main.rs)：

```rust
use kit::scene::Scene;
use kit::shell::{self, App, Config, Now};

impl App for Clock {
    type Look = Style;      // 字体、图标、图片
    type Effect = ();

    fn tick(&mut self, now: Now) {
        self.time = format!("{:02}:{:02}:{:02}", now.wall.hour, now.wall.minute, now.wall.second as u32);
    }

    fn scene(&self, now: Now) -> Scene<Style> {
        // 普通数据：文字、色块、边框、图片，带上这一帧的动画值
        let size = 32.0 * self.pop.value(now.mono);
        // …
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config { name: "Hello", width: 240.0, height: 120.0, radius: 8.0,
                          tray_icon: Some(include_bytes!("../assets/icon.png")),
                          single_instance: true, /* … */ };
    shell::run(config, |start| Clock::new(start.now))?;
    Ok(())
}
```

推荐流程：先在模板自带的网页原型（`hello/proto/index.html`，已接好 GSAP）里把布局和动效调顺手，再把时长、缓动名和起止值抄进 Rust。

## 适不适合你

**适合**：一个常驻屏幕的小窗口，要像原生程序一样好看、动起来顺，开一整天也几乎不占资源。

**暂时不适合**：

- 只支持 Windows（在 Windows 11 上开发）。
- 一个程序一个窗口。
- 伸缩只能固定底边向上长、向下缩。
- 没有控件库和布局引擎，文字、图形、图片的位置和点击判断都自己写。`hello` 里有完整的写法。

## 深入

- [开发手册](docs/开发手册.md)：绘制清单、动效、设置存储、字体和图片。
- `sh tools/check.sh`：格式、Clippy、全部测试。
- `python tools/verify/smoke.py target/release/my_clock.exe`：在临时配置里做冒烟检查，不动你的鼠标。
