# windows-widget-kit

Windows 桌面小组件工具包，Rust + windows-rs。`kit/` 是库，`hello/` 是新程序模板。

- 开发新程序或修改公共接口先读 `docs/开发手册.md`，从 `hello/src/main.rs` 起步。公共模块入口在 `kit/src/lib.rs`。
- 命令在仓库根执行。提交前跑 `sh tools/check.sh`。
- 新程序：`python tools/new.py my_clock`；示例构建：`cargo build --release -p hello`；冒烟：`python tools/verify/smoke.py target/release/hello.exe --instance-env HELLO_INSTANCE`。
- 改内嵌字体应用的界面文字后跑 `python tools/subset-fonts.py <应用目录>`；配置在应用的 `fonts.toml`。
- 原型先行：模板在 `hello/proto/index.html`。
- niuma 仓库以 submodule 引用本仓库，其私有测试通过 `#[path]` 编入 `kit/src/renderer.rs`、`kit/src/shell.rs`；改这两个文件结构时提醒同步 niuma。
