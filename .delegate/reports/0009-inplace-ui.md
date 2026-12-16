# 0009 报告

状态：完成

## 改动
- `crates/translay/src/board.rs`：新建。隐藏的画布窗口，第一次显示才建 HWND 渲染目标；`draw` 给窗口和 `compose` 共用。
- `crates/translay/src/toolbar.rs`：重写成分层窗口。阴影、按钮、提示、旋转图标都画在带 alpha 的画布上，再用 `UpdateLayeredWindow` 贴上去。`place` / `hit` 和原来的测试没改。
- `crates/translay/src/overlay.rs`：遮罩持有 `Rc<Gfx>`、画布和按钮栏。翻译不收遮罩；译文盖在选区上；可切原文；复制、复制文字、保存、关闭按任务单走。
- `crates/translay/src/app.rs`：删掉结果窗口。结果交给遮罩；保存对话框在 `with_app` 外面弹。
- `crates/translay/src/main.rs`：`mod board`，去掉 `mod result`。
- `crates/translay/src/layout.rs`：粗体看行高和全图中位笔画；近灰的字改成同亮度灰色；竖条图标算图标；拆开后再取样背景；普通行高不再被 0.82 缩小。
- `crates/translay/src/result.rs`：删除。
- `crates/translay/Cargo.toml`、`Cargo.lock`：`png` 改为正式依赖；加上保存对话框、本地时间和 `CoTaskMemFree` 要用的 windows 特性。

## 运行过的命令和结果
- `cargo fmt --all -- --check` → 成功。
- `cargo clippy --all-targets -- -D warnings` → 成功。
- `cargo build --release` → 成功。
- `cargo test --release --workspace` → 成功。translay 40 通过、4 个 ignored（`toolbar_sheet`、`render_preview`、两张图标表）。
- `TRANSLAY_PREVIEW=.../menu.png`、`TRANSLAY_LAYOUT_DEBUG=1`，`cargo test --release -p translay render_preview -- --ignored --nocapture` → 成功。日志在 `.delegate/tmp/0009-layout-after.txt`。
- `cargo test --release -p translay toolbar_sheet -- --ignored` → 成功。图在 `.delegate/tmp/toolbar-*.png`，白底和深色底都看过。
- 不带 `--show` 起三次 release，看到 `ready in` 就结束进程：215.0ms、186.0ms、171.1ms。`[overlay] gfx in 0.1ms`。0008 三次是 231.4 / 179.6 / 190.0ms。没有变慢。

## 验收标准逐条核对
- 标准 1：满足。上面四条检查都过了，clippy 把警告当错误。
- 标准 2：按代码核对过，没有弹出遮罩，也没有模拟按键。
  - 翻译：只有空闲或失败才开始。不调用 `hide`。读选区，留下原图，`Phase::Busy(0)`，按钮变成「翻译中」。主窗口分配 id 后 `set_pending`，再把任务交给工作线程。
  - 原位显示：遮罩还在、并且还在等这个 id 时，有图就 `board.show`，阶段改成正在看译文，按钮栏再抬到画布上面。没图就失败，按钮上是提示。
  - 切换：按钮在已完成时改走 `set_base`，原文和译文对调。T 只在空闲或失败时开始翻译，不切换。
  - 复制图片：画布开着就 `compose`，否则读回选区。写进剪贴板之后才收起。回车、Ctrl+C、选区双击、画布双击同一条路。
  - 复制文字：每段有译文用译文，否则原文，段之间 `\n`（剪贴板再换成 `\r\n`）。按钮和 Ctrl+Shift+C。没有译文则不动。
  - 保存：同样先合成或读回，放进待保存槽，收起遮罩，再 `WM_APP_SAVE`。对话框在借用外面：图片目录、`TransLay_年月日_时分秒.png`、PNG 滤镜。取消不算失败。写失败才弹「保存失败」。
  - 关闭：Esc 和关闭按钮都 `hide`。按钮栏、画布、提示一起收，阶段清掉。待保存的图不清。
  - 选区锁定：只在画布可见时。左键不开始新框选，右键也不清。翻译进行中还可以重新框选，这时阶段回到空闲，迟到的结果对不上 id，不再画。
- 标准 3：满足。看过 idle / busy / done / original / failed / tool / hover 的白底，以及 idle 的深色底。白条、圆角、阴影、分隔、蓝色「复制」、翻译中的圆弧、完成后的「译文 / 原文」和复制文字按钮、失败时截断的灰字、矩形选中的蓝底，都在。深色底上阴影看得到。
- 标准 4：满足。`result.rs` 已删。仓库里不再有 `ResultWindow` 或 `WM_APP_CLOSE_RESULT`。`WM_APP + 4` 现在是 `WM_APP_SAVE`。
- 标准 5：满足。前后对照（改前日志 `.delegate/tmp/0009-layout-before.txt`，图在 `.delegate/tmp/before/`）：
  - 粗体：`ui-small`「Save the current…」笔画 2.28，仍是粗体。`Your changes…` 1.66、`Do not ask…` 1.56 改前被当成粗体，改后不是。字色从偏紫（如 `[79, 56, 73]`）变成同亮度灰（`[62, 62, 62]`）。预览里标题仍比正文粗，复选框还在。
  - 颜色：背景通道跨度小、前景也不算饱和时换成灰。菜单和对话框上的字都是灰的。
  - Your library：改前整行留下，左边 12、行高 28，书本图标被擦掉。改后左边收到 42、行高 22，和旁边菜单行一样。预览里图标还在。OCR 原文仍是 `Your ibrary`，译文仍是「你」，这次没有改文字。
  - Search：改前行高 17。改后框高 21、行高 22，不再走 `0.82 * 框高`。预览里和上下行齐。
  - Projects / Beta：Beta 背景从侧栏的 `[250, 250, 250]` 改成药丸的 `[238, 238, 238]`。预览里浅灰药丸还在。
- 标准 6：满足。`Overlay::show` 只抓屏和显示已经建好的遮罩窗口。`Gfx`、按钮栏窗口、画布窗口在 `Overlay::new`。字体要等选区完成、第一次排按钮。画布的 HWND 渲染目标要等第一次把译文盖上去。

## 问题和不确定的地方
- 原位翻译、切换、复制、保存对话框、选区锁定、分层窗口的点击穿透，都只看了代码和离屏 PNG，没有真的弹出遮罩。
- 提示文字除了任务单写明的「复制译文文字」「复制图片（回车）」，其余是我定的：工具名、`翻译（T）`、`翻译中`、`显示原文` / `显示译文`、失败原文、`保存（Ctrl+S）`、`关闭（Esc）`。
- 六个工具点一下选中，再点同一下取消。撤销自己记住选中，点一下开关一次，命令仍会发出。真正画画在 0010。
- 失败文案按 8 个 Unicode 标量截断，「没有识别到文字，请换一块再试」显示成「没有识别到文字，…」，顿号算进了 8 个字。
- 白条边框是 1 个设备像素（画布 DPI 固定 96，1 个 D2D 单位 = 1 物理像素），不是 1 DIP。分隔线宽度按 1 DIP 缩放。
- 按钮栏的位置按不透明条对齐选区，10 DIP 的阴影在这条外面，可能压进选区（间距只有 6 DIP）。
- 40% 的禁用透明度写了，这次没有按钮用到。
- `gfx in 0.1ms` 只包括 Direct2D / DirectWrite 工厂。图标字体是否存在，是在这行日志之后、`ready` 之前查的。

## Claude 验收

- 重跑：fmt、clippy `-D warnings`、`cargo test --release --workspace`（translay 40 通过、4 个 ignored）全部通过。
- 按钮栏样张 `toolbar_sheet` 重新生成并逐张看过：圆角、阴影、分隔、蓝色「复制」、转圈、译文/原文、失败文字截断、工具选中态都符合任务单。
- 抽查关键路径：保存对话框在 `with_app` 外面弹（`main_proc` 先取出待保存图再弹框）；`on_outcome` 只认遮罩可见、`Busy(id)` 对得上的结果；选区锁定只在画布可见时。
- 遗留到 0010：「撤销」不该有选中态（现在点一下切换一次），0010 里改成普通按钮。
- 实机交互（分层窗口点击穿透、画布在遮罩之上）没测，等 0010 后一起试用。
