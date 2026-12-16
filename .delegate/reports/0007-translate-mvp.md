# 0007 报告

状态：部分完成

## 改动
- `crates/translay/Cargo.toml`：修改，依赖加上 `ocr`、`mt`，dev 加上 `png`，`windows` 加上 `Win32_UI_Controls`
- `Cargo.lock`：修改，只给 translay 挂上已有的 `mt`、`ocr`、`png`，没有新包
- `crates/translay/src/main.rs`：修改，声明 `para`、`result`、`worker`
- `crates/translay/src/para.rs`：新建，行合并和 `skip_translation`
- `crates/translay/src/worker.rs`：新建，后台加载、识别、翻译、闲置释放
- `crates/translay/src/result.rs`：新建，译文窗口、`place`
- `crates/translay/src/clipboard.rs`：修改，`copy_text`（`CF_UNICODETEXT`，换行转成 `\r\n`）
- `crates/translay/src/overlay.rs`：修改，选区确定后按 T 收起遮罩并交出图片；`take_focus` 改为 `pub(crate)`
- `crates/translay/src/app.rs`：修改，关掉节能调度，接工作线程和结果窗口

`crates/ocr/`、`crates/mt/`、`tools/`、`docs/`、`research/` 没有改。

## 运行过的命令和结果
- `cargo fmt --all` → 成功
- `cargo fmt --all -- --check` → 成功
- `cargo clippy --all-targets --offline -- -D warnings` → 成功，无警告
- `cargo build --offline` → 成功
- `cargo build --release --offline` → 成功
- `cargo test --release --workspace --offline` → 失败。`mt`、`ocr` 全部通过；`translay` 24 通过，`worker::tests::sample_images` 失败
- 没有跑 `tools\e2e.ps1`、`tools\bench`
- `target\release\translay.exe` 大小：23086080 字节（约 22.0 MiB）
- 启动耗时（`TRANSLAY_LOG` 指到 `.delegate\tmp\startup-N.log`，等 3 秒后结束进程），`[app] ready in`：182.8 ms、185.1 ms、185.3 ms

## 验收标准逐条核对
- 标准 1：满足。`fmt --check`、`clippy --all-targets`（`-D warnings`）、`cargo build --release` 都通过。
- 标准 2：不满足。工作区测试没有全部通过。第 2、4、5 节的单元测试在，并且通过。第 3 节 `det_max_side` 测试在，并且通过。第 8 节测试在：`en-article` 正好 8 段，第 2 段 source 以 `The overlay window` 开头、以 `intervals.` 结尾，每段 target 都有汉字；`ui-small` 至少一段有 target；`zh-article` 是 6 段，但第 5 段有 target，见下面。
- 标准 3：满足。禁止目录没有改动。新增依赖只有任务单第 1 节列的 `ocr`、`mt`、`png`，以及 `windows` 的 `Win32_UI_Controls`。
- 标准 4：代码上满足。回车、双击、右键、Esc、托盘只是原路径；`WM_KEYDOWN` 多了 `VK_T`。没有跑会动键鼠的测试，实机行为没验。
- 标准 5：满足。主线程的 `prepare` / `submit` 只往 channel 发命令；`recognize` / `translate` 在工作线程。结果窗口过程里只 `PostMessage(WM_APP_CLOSE_RESULT)`，`DestroyWindow` 在 `App::close_result` 和 `ResultWindow` 的 `Drop`。
- 标准 6：满足。exe 大小和三次启动耗时写在上面。

## 问题和不确定的地方
- `zh-article` 的第 5 段 OCR 结果是 `快捷键是Win+Shift+A，按 Esc 取消截图。`。汉字 9 个（快捷键是、按、取消截图），ASCII 字母 12 个（Win、Shift、A、Esc）。按任务单公式 `L == 0 || C >= L` 不成立，所以送去英译中了，target 是 `快捷键是 发货+A,ESC`。测试要求这一张图的 target 全是 `None`。公式和这条测试对不上，没有改 `skip_translation`，也没有改断言。
- 剪贴板：只要有一段有 target，就只把这些 target 用 `\r\n\r\n` 连起来；一段 target 都没有才复制各段 source。中英混在同一张图里时，被跳过的段不会进剪贴板。
- 结果窗口没有把隐藏的主窗口设成 owner，关闭消息发到窗口状态里记下的主窗口。`WM_CLOSE`（例如 Alt+F4）也只发 `WM_APP_CLOSE_RESULT`，避免在结果窗口自己的过程里 `DestroyWindow`。
- 引擎占着内存时用 `recv_timeout` 等到距上次 `prepare` / `process` 满 5 分钟再释放；释放之后用阻塞的 `recv` 等下一条命令。

---

## Claude 验收（2026-12-16）

逐行看过全部改动，测试和 clippy 已重跑。Grok 指出的 `zh-article` 不一致是任务单的规则写错了，它没有擅自改规则或断言，做法正确。

Claude 修改的：
- `skip_translation` 改为比较英文单词数和中日韩字数（中文句子夹着 `Win+Shift+A`、`Esc` 时，按字母数会被当成英文）。
- 剪贴板改为每段取译文、没有译文取原文，和窗口上半部分一致（原来有一段译文时，中文段落就不进剪贴板）。
- `WM_APP_CLOSE_RESULT` 的 wParam 带上结果窗口句柄，主窗口对得上才关，防止晚到的关闭消息关掉新窗口。
- 只有提示没有段落时，正文末尾不再多两个空行。

实机还没试用：用户试用前提出改成框选后弹按钮栏（任务 0008）。release exe 23MB（原来 243KB，多出来的是静态链接的 ONNX Runtime），启动 183–197ms（原来 355–378ms，关掉节能调度后建遮罩快了）。
