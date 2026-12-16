# 0007 最小可用的截图翻译：框选后按 T 识别并翻译

## 背景

主程序 `crates/translay` 现在能做的：常驻托盘，Win+Shift+A 弹出冻结的暗屏遮罩，框选后回车、双击或右键把选区图片复制到剪贴板。文字识别库 `crates/ocr`（PP-OCRv5）和翻译库 `crates/mt`（Bergamot 英译中）都已经写好、测完，但还没接进主程序。

这一步把它们接进来，做出最小可用版：**框选后按 T，识别选区里的文字，翻译成中文，在选区旁边弹出一个小窗口显示译文和原文，同时把译文复制到剪贴板。** 原来的回车、双击、右键复制图片不变。

先读：`docs/ARCHITECTURE.md`（线程、模块、弹出流程）、`crates/ocr/src/lib.rs` 的公开接口、`crates/mt/README.md` 和 `crates/mt/src/lib.rs` 的公开接口、`crates/mt/examples/mtbench.rs` 里的 `disable_power_throttling`。

**不要改**：`crates/ocr/`、`crates/mt/`、`tools/`、`docs/`、`research/`。这一步不在遮罩上画字、不做工具栏、不做在线翻译、不做拖选区时提前计算。

已知的事实：

- 模型（不进版本库）：OCR 在 `models/ppocrv5/`（`ocr::Engine::new(models_dir, &opts)` 的 `models_dir` 就是这个目录），翻译的配置在 `models/bergamot/enzh/config.yml`。DLL 由 `mt::Library::load(None)` 自己找（exe 所在目录，再找 `deps/bin`）。
- 加载耗时：OCR 约 200ms，翻译引擎约 170ms。识别一段 10 行英文约 0.45 秒，翻译一屏约 0.1–0.2 秒。
- 一个进程同一时刻只能有一个 `mt::Translator`。
- 两个引擎加起来峰值约 600MB 内存，所以闲置一段时间要释放。
- 测试机是大小核 CPU，不关掉节能调度的话，后台线程会跑在小核上，慢 2.5 倍以上。

## 要做的事

### 1. 依赖（`crates/translay/Cargo.toml`）

- `[dependencies]` 加 `ocr = { path = "../ocr" }`、`mt = { path = "../mt" }`。
- `[dev-dependencies]` 加 `png = "0.18"`（ocr 已经在用，不会下载新包）。
- `windows` 的 feature 缺什么就加什么，别的第三方依赖一个都不加。

### 2. 段落合并 `crates/translay/src/para.rs`（纯函数，不碰 Win32）

```rust
/// 一行 OCR 结果。rect 是 x0, y0, x1, y1（像素，x1、y1 不含），和 ocr::Line 一样。
pub struct LineBox<'a> { pub text: &'a str, pub rect: [i32; 4] }

/// 把按阅读顺序排好的行合并成段落，返回每段的文字。
pub fn merge(lines: &[LineBox<'_>]) -> Vec<String>

/// 以中日韩文字为主、不该送去英译中的文字返回 true。
pub fn skip_translation(text: &str) -> bool
```

`merge` 按顺序看相邻两行 prev、next（prev 是当前段落的最后一行），**同时满足**下面全部条件才把 next 并进当前段落，否则 next 开始新段落：

1. 行高相近：两行高度 h1、h2，`max(h1, h2) <= 1.4 * min(h1, h2)`。
2. next 在 prev 下面，且间距小：`next.y0 >= prev.y0 + h/2` 且 `next.y0 - prev.y1 <= 0.8 * h`，h 取 `min(h1, h2)`。
3. 左右有重叠：`next.x0 < prev.x1 && prev.x0 < next.x1`。
4. prev 不以句末标点结尾：去掉行尾空白和收尾的引号、括号（`" ' ” ’ ) ] 」 』 ）`）后，最后一个字符不是 `. ! ? ; : 。 ！ ？ ； ： …` 之一。

把 next 拼到段落后面时：

- prev 以 `-` 结尾、`-` 前是 ASCII 字母、next 以 ASCII 小写字母开头：去掉 `-`，直接拼（断词连字符）。
- prev 的最后一个字符或 next 的第一个字符是中日韩文字（汉字、假名、谚文、全角标点）：直接拼，不加空格。
- 其他情况：中间加一个空格。

拼之前每行去掉两端空白，空行跳过。

`skip_translation`：数出 ASCII 字母个数 L，和中日韩文字（汉字、假名、谚文）个数 C。`L == 0 || C >= L` 时返回 true。

单元测试（`#[cfg(test)]`）至少要有：上面每个条件各一个能拆开、一个能合并的例子；断词连字符；中文拼接不加空格；`"Save Cancel"` 这种同一行左右两个框不合并（条件 2）；标题字号大、正文小不合并（条件 1）；`skip_translation` 对纯中文、日文、纯数字 `2026.12`、英文、中英混排各一例。

### 3. 识别翻译线程 `crates/translay/src/worker.rs`

主线程不能等识别和翻译，全部放到一个后台线程里做。

```rust
pub struct Job { pub id: u64, pub image: crate::capture::Image, pub dpi: u32 }

pub struct Paragraph {
    pub source: String,
    /// None：没翻译（以中日韩文字为主，或者翻译引擎不可用）
    pub target: Option<String>,
}

pub struct Outcome {
    pub id: u64,
    pub paragraphs: Vec<Paragraph>,
    /// 给用户看的问题说明，例如"本地翻译不可用：……"，没有问题时为 None
    pub notice: Option<String>,
}

pub struct Worker { /* 发命令的 Sender、收结果的 Receiver、线程句柄 */ }

impl Worker {
    /// 启动线程。结果放进内部的 channel 后，给 notify 窗口 PostMessage(WM_APP_RESULT)，
    /// 只是"有结果了"的通知，不带数据（不要用 lParam 传指针）。
    pub fn start(notify: HWND) -> Worker;
    /// 按热键时调用：引擎没加载就加载，加载过了只刷新"最后使用时间"。不阻塞。
    pub fn prepare(&self);
    /// 提交一张图。按提交顺序依次处理。不阻塞。
    pub fn submit(&self, job: Job);
    /// 取出所有已完成的结果，不阻塞。
    pub fn take_results(&self) -> Vec<Outcome>;
}
// Drop：通知线程退出并 join。
```

- `HWND` 不是 `Send`，传进线程时转成 `isize`，线程里再变回来。
- 线程里持有一个 `Engines`（自己定义，测试要用）：`Option<ocr::Engine>`、`Option<(Arc<mt::Library>, mt::Translator)>`，以及最后使用时间。提供 `fn process(&mut self, image: &Image, dpi: u32) -> Outcome`（不含 id 时可以先填 0），这样测试能绕开线程直接调用。
- **加载**：`prepare` 和 `process` 都会先确保两个引擎已加载。加载失败不缓存失败结果，下次再试（DLL 或模型缺了，重试很便宜）。OCR 用 `ocr::Options::default()`，翻译用 1 个翻译线程、不传 overrides。
- **模型目录**：先找 exe 所在目录下的 `models\`，没有再用 `concat!(env!("CARGO_MANIFEST_DIR"), "/../../models")`。
- **闲置释放**：用 `recv_timeout` 等命令，距离最后一次 `prepare` 或 `process` 满 5 分钟，就把两个引擎都释放（drop）。
- **处理一张图**：
  1. OCR 引擎不可用：`notice = "文字识别不可用：{错误}"`，没有段落。
  2. 检测缩放按 DPI 定：`det_max_side = min(1920, ceil(max(w, h) * 96 / dpi))`，至少 32。写成纯函数 `fn det_max_side(w: u32, h: u32, dpi: u32) -> u32` 并测试（100% 缩放 1920×1080 → 1920；200% 缩放 1600×620 → 800；200% 缩放 3200×2000 → 1600；dpi 为 0 时当 96）。其他 OCR 参数用默认值。
  3. 识别结果用 `para::merge` 合成段落。一个段落也没有：`notice = "没有识别到文字"`。
  4. `skip_translation` 为 false 的段落一次传给 `Translator::translate(&texts, false)`，每条译文过 `mt::fix_zh_punct`，再按顺序放回各段的 `target`。
  5. 翻译引擎不可用或翻译出错：所有 `target` 为 None，`notice = "本地翻译不可用：{错误}"`。
- 日志（`eprintln!`，前缀 `[worker]`）：两个引擎各自的加载耗时；每张图的尺寸、dpi、det_max_side、OCR 耗时和行数、段落数、翻译耗时；闲置释放。

### 4. 结果窗口 `crates/translay/src/result.rs`

一个简单的弹出窗口，里面一个只读多行 EDIT 控件，用户可以选中、Ctrl+C 复制其中一部分。

- 窗口类 `TransLay.Result`，`WS_POPUP | WS_BORDER`，扩展样式 `WS_EX_TOPMOST | WS_EX_TOOLWINDOW`（不进任务栏），类样式带 `CS_DROPSHADOW`。
- EDIT：`WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL`，四周留约 8 DIP 的内边距。只读 EDIT 默认是灰底，在父窗口处理 `WM_CTLCOLORSTATIC`，返回白色画刷、黑色文字。
- 字体：`Microsoft YaHei UI`，10pt，按选区所在显示器的 DPI 换算（`lfHeight = -round(10 * dpi / 72)`）。窗口销毁时删掉字体。
- **内容**：EDIT 的换行必须是 `\r\n`。
  - 识别和翻译完成前：`正在识别和翻译…`。
  - 完成后：有 notice 就先写 notice 和一个空行；然后是各段的 target（没有 target 就用 source），段与段之间空一行；如果至少有一段有 target，再写一行 `—— 原文 ——`，然后各段的 source，同样空行分隔。
- **大小**：宽度取选区宽度，限制在 [360, 720] DIP 之间。高度按内容算：用同一个字体 `DrawTextW(DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX)` 量出文字高度，加上内边距，限制在 [80 DIP, 工作区高度的 60%] 之间，超出部分靠滚动条。内容更新后重新算大小和位置。
- **位置**：写成纯函数并测试：

  ```rust
  /// sel：选区；work：选区所在显示器的工作区；size：窗口大小；gap：间距。返回窗口左上角。
  fn place(sel: RECT, work: RECT, size: (i32, i32), gap: i32) -> (i32, i32)
  ```

  x 取 `sel.left`，再限制在 `[work.left, work.right - w]`。下方放得下（`sel.bottom + gap + h <= work.bottom`）就放下方；否则上方放得下就放上方（`y = sel.top - gap - h`）；都放不下就贴着工作区底部（`y = work.bottom - h`，不小于 `work.top`）。gap 取 8 DIP。测试覆盖：下方、上方、都放不下、贴左右边。
- 所在显示器：`MonitorFromRect(sel, MONITOR_DEFAULTTONEAREST)`，用 `GetMonitorInfoW` 取工作区，用 `GetDpiForMonitor(MDT_EFFECTIVE_DPI)` 取 DPI。这个 DPI 也作为 `Job::dpi`。
- **激活**：显示后要成为前台窗口（Esc 才能收到）。用 `overlay.rs` 里的 `take_focus`（把它改成 `pub(crate)`，内容不动），把焦点给 EDIT。
- **关闭**：
  - 窗口失去激活（`WM_ACTIVATE` 且低位是 `WA_INACTIVE`）或用户按 Esc：给主窗口 `PostMessage(WM_APP_CLOSE_RESULT)`，由主窗口销毁它。**不要在结果窗口自己的消息处理里直接销毁**（会重入 `with_app`）。
  - 按热键弹出遮罩时，如果结果窗口还开着，先销毁。
- **按键**：焦点在 EDIT 上，键盘消息发给 EDIT。在 `app.rs` 的消息循环里，`TranslateMessage` 之前拦截：目标窗口属于结果窗口（`GetAncestor(msg.hwnd, GA_ROOT)` 是它）时，Esc → 关闭（同上，发 `WM_APP_CLOSE_RESULT`）；Ctrl+A → 给 EDIT 发 `EM_SETSEL(0, -1)`。处理过的消息不再分发。

### 5. 剪贴板 `crates/translay/src/clipboard.rs`

加 `pub fn copy_text(owner: HWND, text: &str) -> Result<()>`：`CF_UNICODETEXT`，UTF-16、以 0 结尾，复用已有的 `ClipboardLock`。换行统一成 `\r\n`。加一个单元测试，测试把 `&str` 转成剪贴板字节的那部分（不碰真剪贴板）。

### 6. 遮罩 `crates/translay/src/overlay.rs`

- 选区已确定（`Sel::Done`）时按 T（`VK_T`）：和 `confirm` 一样先收起遮罩，再读回选区像素，然后把请求存进 overlay 的一个新字段，交给 `App` 取走：

  ```rust
  pub struct TranslateRequest { pub rect: RECT, pub image: Image }
  pub fn take_request(&mut self) -> Option<TranslateRequest>
  ```

  读回失败就记日志，不产生请求。选区没确定时按 T 什么也不做。
- `overlay_proc` 改成调用 `App` 的一个新方法：它先调 `overlay.handle(...)`，再调 `take_request()`，有请求就开始翻译（见下一节）。
- 其他行为一律不变。

### 7. 主程序 `crates/translay/src/app.rs`、`main.rs`

- `main.rs` 声明新模块。
- `run()` 一开始（单实例检查之后）关掉本进程的节能调度：`SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, ...)`，`ControlMask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED`、`StateMask = 0`，做法照 `mtbench.rs` 的 `disable_power_throttling`。失败只记日志。
- 新消息：`WM_APP_RESULT = WM_APP + 3`（工作线程通知有结果）、`WM_APP_CLOSE_RESULT = WM_APP + 4`。
- `App` 新增：`worker: Worker`、结果窗口（`Option<...>`）、下一个请求编号、当前等待的请求编号 `pending: Option<u64>`。
- 热键弹出遮罩成功后调 `worker.prepare()`；弹出之前先关掉结果窗口（同时 `pending = None`）。
- 收到翻译请求：分配编号，`pending = Some(id)`；按选区创建并显示结果窗口（显示"正在识别和翻译…"）；`worker.submit(Job { id, image, dpi })`。
- 收到 `WM_APP_RESULT`：`take_results()` 取出全部结果。编号不等于 `pending` 的直接丢掉（用户已经关了窗口或者又截了一次）。等于的：更新结果窗口内容；把各段的 target 用 `\r\n\r\n` 连起来复制到剪贴板；一段 target 都没有时复制各段的 source；没有段落时不动剪贴板。然后 `pending = None`。
- 收到 `WM_APP_CLOSE_RESULT`：销毁结果窗口，`pending = None`（之后到的结果直接丢掉，不复制）。
- 日志：从按 T 到结果显示出来的总耗时。

### 8. 测试

除了上面各节要求的单元测试，在 `worker.rs` 里加一个用真模型跑的测试（模型或 DLL 不存在时打印"跳过"并直接返回，不算失败）：

- 用 `png` 读 `crates/ocr/testdata/images/` 下的图（BGRA，做法可以参考 `crates/ocr/examples/common/mod.rs` 的 `load_png`，但不要引用 ocr 的 examples 目录，在测试里自己写），`dpi = 96 * cases.json 里的 scale`。
- `en-article`：正好 8 段，每段都有 target 且含汉字。第 2 段的 source 以 `The overlay window` 开头、以 `intervals.` 结尾。
- `zh-article`：6 段，target 全是 None。
- `ui-small`：至少有一段有 target。
- 一个 `Engines` 依次处理这三张图（不要建多个，一个进程只能有一个 `mt::Translator`）。

## 怎么验证

```
cargo fmt --all
cargo clippy --all-targets
cargo build
cargo build --release
cargo test --release --workspace
```

另外量两个数写进报告（改动前用 `git stash` 不行，你不碰 git；改动前的数我这里有，你只量改动后的）：

- `target\release\translay.exe` 的大小。
- 启动耗时：设环境变量 `TRANSLAY_LOG` 指向 `.delegate\tmp\` 下的一个文件，运行 `target\release\translay.exe`，等 3 秒后结束进程，日志里 `[app] ready in` 那一行的数字。跑 3 次。

**不要运行 `tools\e2e.ps1`、`tools\bench` 或任何会模拟按键、移动鼠标的东西**，实机试用由 Claude 安排。

## 验收标准

1. `cargo fmt --all -- --check`、`cargo clippy --all-targets`（整个工作区无警告）、`cargo build --release` 通过。
2. `cargo test --release --workspace` 全部通过；第 2、3、4、5、8 节要求的测试都在。
3. `crates/ocr/`、`crates/mt/`、`tools/`、`docs/`、`research/` 没有改动；除了第 1 节列的，没有新增依赖。
4. 回车、双击、右键复制图片、Esc 取消、托盘菜单的行为和原来一样（代码上没有被改坏）。
5. 主线程上没有任何会等识别或翻译的调用；结果窗口不在自己的窗口过程里销毁自己。
6. 报告里有 exe 大小和启动耗时。

## 报告

写到 `.delegate/reports/0007-translate-mvp.md`，格式见 `.delegate/RULES.md`。拿不准的设计（比如 Win32 的某个细节和任务单冲突）写进报告，不要擅自改需求。
