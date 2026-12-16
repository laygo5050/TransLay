# TransLay

Windows 桌面截图翻译工具，同时可以当普通截图工具用。目标：弹出快（遮罩 30ms 级）、启动快、翻译快、体积小（约 100MB 以内）。

- 开始新工作前，先读 [research/RESEARCH.md](research/RESEARCH.md)，里面有立项前的实测数据、技术选型和待验证事项。
- 快捷键固定为 Win+Shift+A。系统预留了它，`RegisterHotKey` 会失败，需要改用低级键盘钩子，做法见 RESEARCH.md 第 2 节。
- 默认用本地 OCR 和本地翻译（PP-OCRv5 + Bergamot），Google 翻译只作为可选的在线升级。
- 参考项目：`D:\Code\MiniTranslate`（作者的浏览器翻译插件）。其中 `ocr-layout.mjs` 和 `ocr-worker.js` 的排版、取色逻辑可以移植。
- 技术栈：Rust + `windows` crate 0.62，原生 Win32 / D3D11，不用 Tauri。架构、模块划分和选型理由见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。
- 构建：`cargo build`（debug 版带控制台，能看到日志）、`cargo build --release`。提交前要求 `cargo fmt` 和 `cargo clippy --all-targets` 没有警告。
- 常规开发和测试委托给 Cursor 里的 Grok：任务单放在 `.delegate/tasks/`，用 `tools/grok.ps1 -Name <编号-名称>` 运行，规则见 [.delegate/RULES.md](.delegate/RULES.md)。
