# TransLay

Windows 桌面截图翻译工具，同时可以当普通截图工具用。目标：弹出快（遮罩 30ms 级）、启动快、翻译快、体积小（约 100MB 以内）。

- **进度和下一步见 [docs/NEXT.md](docs/NEXT.md)**，新会话先读它。
- 开始新工作前，先读 [research/RESEARCH.md](research/RESEARCH.md)，里面有实测数据、技术选型和待验证事项。
- 快捷键固定为 Win+Shift+A。系统预留了它，`RegisterHotKey` 会失败，需要改用低级键盘钩子，做法见 RESEARCH.md 第 2 节。
- 默认用本地 OCR 和本地翻译（PP-OCRv5 + Bergamot），Google 翻译只作为可选的在线升级。
- 参考项目：MiniTranslate（作者的浏览器翻译插件，原来在 `D:\Code\MiniTranslate`）。其中 `ocr-layout.mjs` 和 `ocr-worker.js` 的排版、取色逻辑可以移植。
- 技术栈：Rust + `windows` crate 0.62，原生 Win32 / D3D11，不用 Tauri。架构、模块划分和选型理由见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。
- 构建：`cargo build`（debug 版带控制台，能看到日志）、`cargo build --release`。提交前要求 `cargo fmt` 和 `cargo clippy --all-targets` 没有警告。OCR 模型不进仓库，用 `tools/fetch-models.ps1` 准备。

## 工作方式（用户定的，每个会话都要遵守）

- **用中文回复。**
- **分工：Claude 出方案、Grok 干活、Claude 验收。**
  - Claude 负责：方案和技术选型、接口设计、关键部分（低级键盘钩子、30ms 遮罩、OCR 排版移植这类对性能或正确性要求高的），以及最后的验收。
  - 常规的开发、测试、验证交给 Cursor 里的 Grok（`grok-4.7-high-fast`）。
  - 原因：用户的 Claude 额度贵，Grok 额度多，但用户信不过 Grok 的水平。
- **只用 Cursor 里的 Grok**，通过 `cursor-agent` 调用。**不要用单独的 Grok CLI**：PATH 上的 `agent` 命令就是那个，不要调。`tools/grok.ps1` 已经写好了正确的调用方式。
- **委托流程**：
  1. 任务单写在 `.delegate/tasks/<编号-名称>.md`：目标、涉及的文件、接口、怎么测、验收标准，越具体越好。规则见 [.delegate/RULES.md](.delegate/RULES.md)。
  2. 改动全部暂存（暂存区就是验收基线），然后在后台运行 `tools/grok.ps1 -Name <编号-名称>`，等它结束。
  3. 读报告 `.delegate/reports/<编号-名称>.md`，再对着暂存区逐行看它的改动（`git diff`）。自己重跑测试和测量，**不能只看 Grok 的报告就验收**。
  4. 验收通过就暂存、直接提交到 `main`，不用再问（用户已授权）。**推送到 GitHub 前要先问用户。** Grok 自己不碰 git。
- **委托的边界**：
  - 几行的小改动自己做，比写任务单和审查更省。
  - 同一块 Grok 连续两次做不好，就收回来自己做。
  - Grok 断线（Cursor 服务器连不上）时，看 `git status` 和日志，判断它做到哪里，再决定是重跑还是自己接着做。
  - 要让 Grok 删东西、装软件、下载大文件，先问用户。
- **会接管键盘鼠标的测试**（`tools/e2e.ps1`、`tools/bench` 等）要先问用户：
  - 问的时候说明会动鼠标、模拟按键、覆盖剪贴板，以及大约要多久。
  - 用户的 VMware 虚拟机在前台、抓着键鼠时，模拟的按键会被吞掉，要提醒用户先按 Ctrl+Alt 让它放开键鼠。
  - 改显示设置（比如转屏）每次都要单独征得同意；恢复时用 `[NullString]::Value`，不要用 `$null`。
- `.ps1`、`.cmd` 脚本只用 ASCII（系统代码页是 GBK，Windows PowerShell 5.1 读无 BOM 的 UTF-8 会出错），换行用 CRLF（`.gitattributes` 已经固定）。
