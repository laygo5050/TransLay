# 0008 框选后的按钮栏：翻译、复制图片、取消

## 背景

任务 0007 做好了"框选后按 T 识别并翻译"。用户试用前就提出：靠快捷键不方便，框选完最好直接有个"翻译"按钮。

这一步加一个按钮栏：**框选松手后，在选区旁边出现一排按钮：`翻译`、`复制图片`、`取消`**。点了分别等于按 T、按回车、按 Esc。原有的快捷键全部保留。

先读：`docs/ARCHITECTURE.md`（线程、弹出流程、多显示器），`crates/translay/src/overlay.rs`（框选状态 `Sel`、`handle`、`confirm`、`translate`、`hide`），`crates/translay/src/app.rs`（`on_overlay`、`begin_translate`、`with_app` 的重入规则），`crates/translay/src/result.rs`（GDI 字体、DPI 换算的写法可以参考）。

**不要改**：`crates/ocr/`、`crates/mt/`、`tools/`、`docs/`、`research/`，`worker.rs`、`para.rs`、`result.rs`、`clipboard.rs`。不加任何依赖（`windows` 的 feature 缺了可以加）。

## 要做的事

### 1. 按钮栏窗口 `crates/translay/src/toolbar.rs`（新建）

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarCmd { Translate, CopyImage, Cancel }

pub struct Toolbar { /* hwnd、字体、当前 DPI、悬停的按钮…… */ }

impl Toolbar {
    /// 建好隐藏的窗口。遮罩创建时调用一次（启动、显示设置变化后重建遮罩时），不在弹出遮罩时建。
    pub fn new(hinst: HINSTANCE) -> Result<Toolbar>;
    /// 按选区摆好并显示。screen：选区右下角所在显示器的矩形（虚拟桌面坐标）；dpi：那块显示器的 DPI。
    pub fn show(&mut self, sel: RECT, screen: RECT, dpi: u32);
    pub fn hide(&mut self);
}
// Drop：销毁窗口和字体。
```

- **窗口**：类名 `TransLay.Toolbar`，`WS_POPUP`，扩展样式 `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`。处理 `WM_MOUSEACTIVATE` 返回 `MA_NOACTIVATE`。**点按钮不能让遮罩失去焦点**，T、回车、Esc 要照样能用。
- **层级**：遮罩是全屏的置顶窗口。每次 `show` 都用 `SetWindowPos(HWND_TOPMOST, ..., SWP_NOACTIVATE | SWP_SHOWWINDOW)`，保证在遮罩上面。
- **外观**（尺寸都是 DIP，按 dpi 换算成像素）：
  - 高 32；白底，1 像素 `#C8C8C8` 边框。
  - 三个按钮从左到右依次为 `翻译`、`复制图片`、`取消`。字体 `Microsoft YaHei UI` 9pt（`lfHeight = -round(9 * dpi / 72)`），文字黑色、在按钮里居中。每个按钮宽 = 文字宽 + 左右各 12。文字宽用 `GetTextExtentPoint32W` 量。
  - `翻译` 是主按钮：文字加粗（`FW_SEMIBOLD`）。
  - 鼠标悬停的按钮画 `#E5E5E5` 底色；鼠标在按钮上时光标是手形（处理 `WM_SETCURSOR`）。悬停用 `TrackMouseEvent(TME_LEAVE)` 跟踪，移出窗口时清掉。
  - 按钮之间画 1 像素 `#E0E0E0` 的竖分隔线，上下各留 6。
  - 用 GDI 在 `WM_PAINT` 里画，先画到内存 DC 再一次 `BitBlt`，避免闪烁。`WM_ERASEBKGND` 返回 1。
  - DPI 和上次不同时重建字体、重新量宽度。
- **点击**：在按钮上按下并在同一个按钮上松开才算点击（`WM_LBUTTONDOWN` 记下按钮，`WM_LBUTTONUP` 时对得上才执行）。执行方式：调用 `crate::app::with_app(|app| app.on_toolbar(cmd))`。此时是消息循环直接分发来的，`App` 没有被借用，可以直接调用。**其他消息里不要调用 `with_app`**：遮罩收起时会同步隐藏按钮栏，那时 `App` 正被借用。
- **纯函数（要有单元测试）**：

  ```rust
  /// 按钮栏左上角。sel：选区；screen：显示器矩形；size：按钮栏大小；gap：间距。
  fn place(sel: RECT, screen: RECT, size: (i32, i32), gap: i32) -> (i32, i32)
  /// 各按钮的矩形（按钮栏内坐标）。widths：各按钮宽度；height：按钮栏高度。
  fn layout(widths: &[i32], height: i32) -> Vec<RECT>
  /// 点在哪个按钮上
  fn hit(buttons: &[RECT], x: i32, y: i32) -> Option<usize>
  ```

  `place` 的规则：右边和选区右边对齐（`x = sel.right - w`），再限制在 `[screen.left, screen.right - w]`。选区下方放得下（`sel.bottom + gap + h <= screen.bottom`）就放下方；否则上方放得下（`sel.top - gap - h >= screen.top`）就放上方；都放不下就放在选区里面的右下角（`y = sel.bottom - gap - h`），再限制在 `[screen.top, screen.bottom - h]`。gap 取 6 DIP。
  测试覆盖：下方、上方、选区里面、贴左边界、贴右边界；`layout` 的按钮首尾相接、从 0 开始；`hit` 在按钮上、按钮之间的边界、栏外。

### 2. 遮罩 `crates/translay/src/overlay.rs`

- `Overlay` 持有一个 `Toolbar`，在 `Overlay::new` 里建。建失败就当遮罩创建失败返回错误（和其他资源一样）。
- 什么时候显示、隐藏：
  - `WM_LBUTTONUP` 后选区变成 `Sel::Done(r)`：显示按钮栏。显示器选 `(r.right - 1, r.bottom - 1)` 所在的那块屏幕（`screens` 里 `cap.rect` 包含这个点的），找不到就用和选区重叠面积最大的那块；DPI 用那块屏幕遮罩窗口的 `GetDpiForWindow`。
  - 开始新的拖动（`WM_LBUTTONDOWN` 进入 `Sel::Dragging`）、右键清掉选区、`hide()`：隐藏按钮栏。
  - `confirm()`、`translate()` 里本来就先调 `hide()`，所以会跟着隐藏，不用另外处理。
- 新增 `pub fn command(&mut self, cmd: ToolbarCmd)`：`Translate` → `translate()`；`CopyImage` → `confirm()`；`Cancel` → `hide()`。选区不是 `Sel::Done` 时什么也不做（`translate`、`confirm` 本来就这样）。

### 3. 主程序 `crates/translay/src/app.rs`、`main.rs`

- `main.rs` 声明 `toolbar` 模块。
- `App` 新增 `pub(crate) fn on_toolbar(&mut self, cmd: ToolbarCmd)`：调 `overlay.command(cmd)`，然后像 `on_overlay` 一样取走翻译请求，有就 `begin_translate`。把 `on_overlay` 里"取请求、开始翻译"的那段提成一个两处共用的私有方法，不要复制粘贴。
- 日志：点击按钮时打一行 `[toolbar] {cmd:?}`。

### 4. 保持不变的

- 回车、双击选区内部、右键、Esc、T 的行为不变。
- 弹出遮罩的速度：按钮栏只在 `Overlay::new` 时创建，弹出时不建窗口、不建字体。
- 多显示器：选区跨屏时按钮栏跟着选区右下角那块屏幕走。

## 怎么验证

```
cargo fmt --all
cargo clippy --all-targets
cargo build --release
cargo test --release --workspace
```

再量启动耗时：环境变量 `TRANSLAY_LOG` 指向 `.delegate\tmp\` 下的一个文件，运行 `target\release\translay.exe`，等 3 秒后结束进程，记日志里 `[app] ready in` 的数字，跑 3 次。改动前是 183–197ms。

**不要运行 `tools\e2e.ps1`、`tools\bench` 或任何会模拟按键、移动鼠标的东西**，实机试用由 Claude 安排。

## 验收标准

1. `cargo fmt --all -- --check`、`cargo clippy --all-targets`（整个工作区无警告）、`cargo build --release` 通过。
2. `cargo test --release --workspace` 全部通过；第 1 节要求的 `place`、`layout`、`hit` 测试都在。
3. 只改了 `overlay.rs`、`app.rs`、`main.rs`、`Cargo.toml`（如需 feature），新建了 `toolbar.rs`；没有新增依赖。
4. 按钮栏窗口带 `WS_EX_NOACTIVATE`，处理了 `WM_MOUSEACTIVATE`；只在点击时调用 `with_app`。
5. 弹出遮罩的路径上（`Overlay::show`）没有新增创建窗口、字体的调用。
6. 报告里有启动耗时。

## 报告

写到 `.delegate/reports/0008-toolbar.md`，格式见 `.delegate/RULES.md`。拿不准的地方写进报告，不要擅自改需求。
