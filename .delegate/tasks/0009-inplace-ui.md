# 0009 框选后的编辑界面（一）：原位译文、按钮栏重做

## 背景

现在点「翻译」会收起遮罩，另开一个小窗口显示译文。用户要的是**原位翻译**：遮罩不收，选区里的截图原地换成译文图（译文按原来的位置、字号、颜色盖在原文上）。用户很在意外观，按钮栏要重做得好看。

已经做好、可以直接用的（Claude 写的，在暂存区里）：

- `gfx.rs`：Direct2D/DirectWrite 的封装。`Gfx`（单线程工厂，每个线程各建一份），`Canvas`（DIB + DC 渲染目标，软件渲染；`alpha=true` 时是预乘透明度，给分层窗口用），`hex()`/`rgb()`/`rect_f()`/`rounded()`。测试里有 `save_png`、`tmp_dir`、`icon_sheet`、`icon_pick`。
- `layout.rs`：OCR 框 → 段落（`Block`），取背景色、文字色、居中、粗体、行高。
- `paint.rs`：`compose(gfx, src, blocks, targets) -> Image`，把译文画回原图。
- `worker.rs`：`Outcome` 新增 `image: Option<Image>`（译文图，和提交的图一样大），`notice` 在没有译文时说明原因。
- `worker::tests::render_preview`（`#[ignore]`）：把样图的译文图写到 `.delegate/tmp/preview-*.png`。`TRANSLAY_LAYOUT_DEBUG=1` 会打印每段的排版参数。

要删掉的：`result.rs`（旧的结果小窗口）、`app.rs` 里的 `WM_APP_CLOSE_RESULT`、`pretranslate`、`close_result*`、`copied_text`、`ResultWindow` 相关的一切。`toolbar.rs` 整个重写（现在是 GDI 画的直角白条，太丑）。

## 要做的事

### 1. 画布窗口 `crates/translay/src/board.rs`（新建）

盖在选区上、和选区一样大的窗口，显示"底图"（原图或译文图）。下一个任务 0010 要在它上面画标注，所以画图代码要按下面的接口写。

- 窗口：`WS_POPUP`，扩展样式 `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`。在 `Overlay::new` 里建好、隐藏（和按钮栏一样，弹出遮罩时不建窗口）。`WM_MOUSEACTIVATE` 返回 `MA_NOACTIVATE`，键盘焦点始终留在遮罩上。`WM_DPICHANGED` 返回 0。
- 渲染：主线程的 `Gfx` 建 `ID2D1HwndRenderTarget`（`D2D1_RENDER_TARGET_TYPE_DEFAULT`，像素格式 B8G8R8A8 + IGNORE，dpi 96，这样 1 个 D2D 单位 = 1 物理像素）。`EndDraw` 返回 `D2DERR_RECREATE_TARGET` 时丢掉渲染目标和位图，下次重建。窗口大小变了用 `Resize`。
- 接口：

```rust
pub struct Board { /* hwnd, 渲染目标, 底图 */ }
impl Board {
    pub fn new(hinst: HINSTANCE, gfx: Rc<Gfx>) -> Result<Board>;
    /// 显示在 rect（虚拟桌面坐标）上，底图换成 base（大小必须等于 rect）。
    pub fn show(&mut self, rect: RECT, base: Image);
    /// 换底图（原图/译文切换），位置不变。
    pub fn set_base(&mut self, base: Image);
    pub fn hide(&mut self);
    pub fn is_visible(&self) -> bool;
    /// 按当前显示的内容（底图 + 0010 的标注）合成一张图，用于复制、保存。软件渲染，1:1。
    pub fn compose(&self) -> Result<Image>;
}
```

- 画图代码写成 `fn draw(rt: &ID2D1RenderTarget, ...)`：屏幕上画（HwndRenderTarget）和 `compose`（`gfx::Canvas` 的 DC 渲染目标）调同一个函数。底图在每个渲染目标上各缓存一份 `ID2D1Bitmap`，底图换了才重建。
- 显示时要在遮罩之上、按钮栏之下：显示画布后再把按钮栏 `SetWindowPos(HWND_TOPMOST, SWP_NOACTIVATE|SWP_NOMOVE|SWP_NOSIZE)` 一次。
- 本任务里画布上的鼠标：双击 = 复制图片（同回车）。其他点击不做事。

### 2. 按钮栏重写 `crates/translay/src/toolbar.rs`

**外观要求（用户特别在意，务必做到）**：

- 分层窗口：`WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`，`WS_POPUP`。用 `gfx::Canvas::new(.., alpha = true)` 画，`UpdateLayeredWindow(.., ULW_ALPHA)`，`BLENDFUNCTION { AlphaFormat: AC_SRC_ALPHA, SourceConstantAlpha: 255 }`。不再用 WM_PAINT。
- 尺寸都是 DIP，乘 `dpi / 96`：栏高 40，圆角 8，按钮 32×32、圆角 6，按钮间距 2，栏内边距 4，分隔线 1×16（颜色 #E5E5E5，左右各留 4）。
- 栏：白底，1px 边框 `rgba(0,0,0,0.10)`；**阴影**：窗口四周留 10 DIP 边，画 8 层依次外扩 1 DIP 的圆角矩形，黑色，不透明度从 0.05 递减到 0，整体下移 2 DIP。窗口不透明的部分才接收鼠标；阴影区处理 `WM_NCHITTEST` 返回 `HTTRANSPARENT`，点击落到下面的遮罩。
- 图标字体 `Segoe Fluent Icons`（没有就用 `Segoe MDL2 Assets`，`gfx.has_family` 判断），16 DIP，颜色 #1F1F1F。文字 `Microsoft YaHei UI` 12 DIP。按钮悬停底色 `rgba(0,0,0,0.06)`，按下 `rgba(0,0,0,0.10)`，禁用时图标和文字 40% 不透明。
- 主按钮「复制」：蓝底 #0A64D8（悬停 #0B5CC4，按下 #0A51AD），白色图标 ✓（E73E）+ 白字「复制」，宽度按文字算，左右内边距 10。
- 「翻译」按钮：图标 F2B7 + 文字「翻译」。
- 悬停 0.5 秒显示**提示**：另一个小分层窗口，深色圆角（#2B2B2B，圆角 4，内边距 6×4），白字 12 DIP，内容如「复制图片（回车）」，显示在按钮正下方（下方放不下放上方）。鼠标离开或点击时隐藏。

**按钮（从左到右）**：

`[矩形][椭圆][箭头][画笔][马赛克][文字] | [撤销] | [翻译] | [保存][关闭][✓ 复制]`

- 图标码位（已在样张上核对）：矩形 E739、箭头 E8AD、画笔 E70F、马赛克 E80A、文字 E8D2、撤销 E7A7、保存 E74E、关闭 E711、复制 ✓ E73E、翻译 F2B7、复制文字 E8C8。**椭圆没有可靠的码位，用 D2D 画**：`DrawEllipse`，直径 14 DIP，线宽 1.5 DIP，同图标颜色。
- 本任务里六个绘图工具和「撤销」只要能显示、悬停、点了能切换"选中"样式（选中：底色 `rgba(10,100,216,0.12)`，图标 #0A64D8）就行，功能在 0010 做。
- 「翻译」的状态（`Toolbar::set_translate(TranslateState)`）：
  - `Idle`：「翻译」。
  - `Busy`：图标位置换成转圈（蓝色 #0A64D8 的 270° 圆弧，线宽 2 DIP，圆头，`SetTimer` 每 30ms 转 18°，只在 Busy 时开定时器），文字「翻译中」，不响应点击。
  - `Done { original: bool }`：按钮呈选中样式，文字显示当前画面是「译文」还是「原文」，点击切换。右边多出一个「复制文字」图标按钮（E8C8，提示「复制译文文字」）。
  - `Failed(String)`：文字变成灰色的简短说明（超过 8 个字截断加"…"），提示里放完整说明。可以再点一次重试。
- 按钮栏宽度随状态变；位置仍用 `place()`：右边和选区右边对齐，优先放下方。状态变了要重新摆位置。

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool { Rect, Ellipse, Arrow, Pen, Mosaic, Text }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarCmd {
    Tool(Tool), Undo, Translate, CopyText, Save, Close, Copy,
}
```

`place`/`layout`/`hit` 这些纯函数继续保留并测试。

### 3. 遮罩 `crates/translay/src/overlay.rs`

- 遮罩拥有一个 `Rc<Gfx>`（主线程用，按钮栏、画布、提示共用），在 `Overlay::new` 里建。量一下启动耗时变化，写进报告。
- 状态：`Sel::Done` 之后加一个翻译阶段 `enum Phase { Idle, Busy(u64 /*请求 id*/), Done { original: bool }, Failed }`，以及 `translated: Option<(Image /*译文图*/, String /*译文文字*/)>`。
- 点「翻译」或按 T（`Phase::Idle`/`Failed` 时）：**不收起遮罩**，读回选区图（`self.read(r)`），存 `TranslateRequest`（加上 `dpi` 字段，用选区右下角所在屏幕的 `GetDpiForWindow`），`Phase::Busy(0)`，按钮栏 `Busy`。主窗口拿走请求、分配 id 后调 `overlay.set_pending(id)`。
- `pub fn on_outcome(&mut self, outcome: Outcome)`：只在遮罩还显示、`Phase::Busy(id)` 的 id 对得上时处理。有 `image`：画布 `show(sel, image)`，`Phase::Done { original: false }`，按钮栏 `Done`。没有 `image`：`Phase::Failed`，按钮栏 `Failed(notice)`。
- 切换原文/译文：画布 `set_base(原图或译文图)`。原图在点翻译时读回后留一份。
- 有画布显示时（已翻译）**选区锁定**：遮罩上的左键按下不再开始新选区（选区外也一样），右键不清选区。没翻译时和现在一样。
- 复制（✓ 按钮、回车、`Ctrl+C`、双击选区）：画布显示着就用 `board.compose()`，否则 `self.read(r)`；复制到剪贴板后收起。
- 复制文字（按钮、`Ctrl+Shift+C`）：译文文字（每段有译文用译文，否则原文，段与段之间换行）进剪贴板，然后收起。
- 保存（按钮、`Ctrl+S`）：合成图存进 `App` 的待保存槽，收起遮罩，`PostMessageW(main, WM_APP_SAVE)`。主窗口处理这个消息时**在 `with_app` 外面**弹 `GetSaveFileNameW`（`Win32_UI_Controls_Dialogs` 特性；默认文件夹"图片"，文件名 `TransLay_YYYYMMDD_HHMMSS.png`，过滤器 PNG），用 `png` crate 编码保存（把 `png` 从 dev-dependencies 挪到 dependencies）。保存失败弹 `MessageBoxW` 说明。
- 关闭（按钮、Esc）：收起，画布、按钮栏、提示都隐藏，状态清空。
- 收起遮罩时一定要把画布和按钮栏一起藏掉。

### 4. 主程序 `crates/translay/src/app.rs`、`main.rs`

- 删掉结果窗口那套（见背景）。`on_worker_result` 把每个 `Outcome` 交给 `overlay.on_outcome`，日志打印从点翻译到显示的耗时。
- 新消息 `WM_APP_SAVE = WM_APP + 4`（复用原来关闭结果窗口的编号）。
- `main.rs` 删 `mod result`，加 `mod board`。

### 5. 排版遗留问题 `layout.rs`（可以改 `paint.rs`）

用 `render_preview`（`TRANSLAY_PREVIEW=D:/code/TransLay/.delegate/tmp/menu.png`，这张图是一个侧边栏菜单：每行一个图标加一个词）和 `TRANSLAY_LAYOUT_DEBUG=1` 对照着改。改完把 `preview-*.png` 和原图拼在一起看（`.delegate/tmp/` 里），报告里写每个问题前后的变化。

1. **粗体误判**：小字号的常规体笔画也有 1.6 像素左右，`stroke / line_h` 超过 0.085 被当成粗体（ui-small 里 "Your changes will be lost…"、"Do not ask me again"，menu 里 "Search" 都是常规体）。改成：`stroke >= max(0.1 * line_h, 1.3 * 同一张图里所有段落笔画宽度的中位数)` 才算粗体，并且段落数少于 3 时只用第一个条件。ui-small 的 "Save the current document before closing?" 是粗体，要保持。
2. **文字颜色偏紫/偏红**：ClearType 文字边缘有彩色像素，`ink_color` 取平均后得到 `[79,56,73]` 这种颜色（原文是灰黑色）。背景是中性色（三通道最大差 < 12）且算出的文字色饱和度不高（三通道最大差 < 60）时，换成同亮度的灰色。
3. **"Your library" 的书本图标被擦掉**、译文字号偏大：OCR 文字是 "① Your ibrary"，框把图标包进来了（框高 28，普通行 21–22）。查 `icon_gap` 为什么没认出来（图标由几根竖条组成），修好后图标要保留，字号和其他菜单项一致。
4. **"Search" 字号偏小**（line_h 17，其他项 21–22）：去掉图标后重新算高度的 `refit_trimmed` 用了不合适的参考值，查清楚并修好。
5. "Projects Beta" 拆成两段后，"Beta" 那段的背景色仍是整行的（白），擦除时把浅灰的胶囊底色抹掉了。拆开后的每段重新取背景色。

不要为了某张图写死规则；`layout::tests` 里的测试要继续通过，可以加测试。

## 怎么验证

- `cargo fmt --all -- --check`、`cargo clippy --all-targets -- -D warnings`、`cargo build --release`、`cargo test --release --workspace` 全部通过。
- 启动耗时：`TRANSLAY_LOG` 指到 `.delegate\tmp\0009-ready-N.log`，跑 3 次，记 `[app] ready in`。
- 按钮栏外观：写一个 `#[ignore]` 测试，把按钮栏在各状态下（Idle、Busy、Done、Failed、选中某个工具、悬停某个按钮）画到 PNG（`.delegate/tmp/toolbar-*.png`，白底和深色底各一张），自己看一遍再写报告。按钮栏的绘制要能脱离窗口单独调用（`fn render(state, size, dpi) -> Canvas` 这种），才好测。
- 不要运行会弹全屏遮罩或模拟按键的程序。实机试用由人来做。

## 验收标准

1. 上面的检查全部通过，没有警告。
2. 点翻译不收遮罩；译文图出现在选区原位；能切换原文/译文；复制得到的是当前显示的图；复制文字、保存、关闭都按上面的规则工作（代码上对得上，报告里逐条说明）。
3. 按钮栏按上面的外观要求实现，PNG 样张在 `.delegate/tmp/` 里。
4. `result.rs` 和结果窗口相关代码全部删掉，没有死代码。
5. 排版遗留问题逐条有前后对比。
6. 弹出遮罩的路径上不新建窗口、字体、渲染目标（30ms 目标）。

## 报告

写到 `.delegate/reports/0009-inplace-ui.md`：改了哪些文件、跑了什么命令和结果、验收标准逐条核对、启动耗时、排版问题前后对比、不确定的地方。
