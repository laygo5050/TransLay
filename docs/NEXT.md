# 进度和下一步（2026-12-16）

新会话先读这份，再读 `CLAUDE.md` 里的"工作方式"。

## 已经做完的

| 内容 | 提交 / 任务单 |
|---|---|
| 调研、原型、Grok 委托流程 | `4b80956` |
| Rust 骨架：Win+Shift+A 低级键盘钩子、常驻截屏遮罩、框选 | `c79e78d` |
| 托盘图标和菜单、单实例、选区复制到剪贴板 | `18c7d0c`（0002） |
| 弹出测速工具 `tools/bench`、端到端测试 `tools/e2e.ps1` | `9114dd3`（0003） |
| 弹出优化：热启动中位数约 18ms | `c9e7e77` |
| 多显示器：每块屏幕一个遮罩、选区可跨屏、支持转屏、显示设置变化时重建 | `51bb5db`、`79eea70`（0004） |
| OCR 实测：`crates/ocr`（PP-OCRv5 + ONNX Runtime）、11 张测试图、测速和 Windows OCR 对照 | `ec2b490`（0005） |
| 翻译实测：`crates/mt`（Bergamot 包成 C 接口 DLL，Rust 按需加载）、构建脚本、测速和 Google 对照、许可证 | `1104c8c`（0006） |
| 框选后识别并翻译：后台识别翻译线程（按需加载模型、空闲 5 分钟释放、关掉节能调度、检测缩放按 DPI） | `e6ffdd4`（0007） |
| 排版移植（`layout.rs`）、译文按原位置画回截图（`paint.rs`、`gfx.rs` 用 Direct2D）、按钮栏重做成分层窗口 | `b997987`（0008、0009） |
| 标注工具：矩形、椭圆、箭头、画笔、马赛克、文字，颜色粗细属性条、撤销 | `0206328`（0010） |

现在的程序能做的：常驻托盘，按 Win+Shift+A 弹出冻结的暗屏，框选后选区旁边出现按钮栏：

- 「翻译」（或按 T）：识别并翻译，译文按原位置、字号、颜色盖在截图上；可切换原文，可复制文字（Ctrl+Shift+C）。
- 标注：R 矩形、E 椭圆、A 箭头、P 画笔、M 马赛克、X 文字；按住 Shift 画正方形或圆；Ctrl+Z 撤销。
- 「✓ 复制」、回车或 Ctrl+C：复制图片（带译文和标注）；Ctrl+S 保存 PNG；Esc 关闭。

程序启动到就绪约 200ms。第一次翻译要加载模型，慢半秒左右。

## 用户这几次提的要求（新会话照做）

- **很在意外观**：界面、按钮要好看。喜欢简洁，但该有的功能可以加。
- UI 怎么优化，**不要问用户、不要找用户确认，Claude 自己把控**。
- 分工：加个按钮这类小改动 Claude 自己做；耗 token 的大块功能写任务单交给 Grok（Claude 额度紧时更是这样）。
- 做完了就启动程序叫用户试用。带日志启动：先设环境变量 `TRANSLAY_LOG` 为 `.delegate\tmp\trial.log` 的完整路径，再运行 `target\release\translay.exe`。

## 下一步（建议顺序）

### 1. 等用户实机试用 0009、0010

两个任务的测试和样张都过了，但都没在真机上点过。重点看：

- 文字工具用中文输入法时，候选框是不是在光标处（只接了 `ImmSetCompositionWindow`）。
- 选区贴着屏幕上沿时，属性条会不会画到屏幕外（没有夹回屏幕内）。
- 按钮栏阴影那一圈能不能点穿，阴影会不会盖住选区边。
- 按住 Shift 后要等鼠标再动一下，预览才变成正方形或圆。
- 文字工具的 `WM_CHAR` 不拼 UTF-16 代理对，emoji 这类字会坏。
- 真实截图上的译文排版：字号、颜色、行首图标、按钮文字居中。看样张：

  ```powershell
  cargo test --release -p translay render_preview -- --ignored --nocapture
  ```

  图在 `.delegate/tmp/preview-*.png`。要加别的图，用环境变量 `TRANSLAY_PREVIEW`（多张用分号隔开，按 96 DPI 算）。调排版时设 `TRANSLAY_LAYOUT_DEBUG=1`，会打印每个段落的参数。

用户反馈的问题，小的 Claude 自己改，大的写任务单给 Grok。

### 2. 提前计算

按热键后先对鼠标所在屏幕做整屏检测。拖选区时，已经完整框进来的行就开始识别，松手时只剩被选区边缘切到的行要补。目标是点「翻译」后很快出结果。要先把 `ocr::Engine` 拆成"检测"和"识别若干矩形"两个接口。

### 3. 钉在屏幕上（贴图）

按钮栏还缺「钉住」：把选区（带译文和标注）变成置顶的小窗口，可拖动、滚轮缩放、双击或 Esc 关闭。按钮样式和现有按钮栏一致。

### 4. 发布打包

- `MSVCP140.dll`、`VCRUNTIME140_1.dll`、`translay_bergamot.dll` 放在 exe 旁边。
- `models/` 放在 exe 旁边（`worker.rs` 的 `models_dir` 已经先找 exe 旁边，找不到才用仓库里的）。
- CPU 没有 AVX2 时 Bergamot 加载会失败，确认按钮栏给出的提示用户看得懂。
- 总体积目标约 100MB 以内。

### 5. Google 在线翻译（可选的升级）

- 先出本地译文，Google 的结果到了再替换。
- 一张截图只发一个请求。
- 失败、被限流或超时就保留本地译文。

### 零散的待查和优化

- **识别输出整块复制**：每行要把约 11MB 的输出复制一遍（`lib.rs` 的 `run_f32`），可以直接在 ONNX Runtime 的输出上解码。
- **检测前的缩小太慢**：面积平均整屏要约 46ms，可以改用 GPU 缩小（遮罩已经有这一帧的纹理）。
- **每次推理的固定开销**：约十几毫秒，原因还没查。
- **DirectML**：在核显上跑测速时显卡被系统重置了一次（887A0005），屏幕可能闪一下。**再试之前先问用户。**
- **int8 量化**：识别模型量化后可能更快，但要 Python 工具链，量化后要重新核对准确率。
- **Present 偶尔要等约 20ms**：可以试可等待交换链或 DirectComposition。
- **多显示器还没验证的情况**：两块显卡、HDR。
- **Bergamot 提交内存虚高**：marian 的工作区每次按 128MB 申请，1 个线程提交约 395MB、实际只用约 170MB。可以给上游打补丁改小（WASM 版是 1MB）。
- **Bergamot 质量**：技术文档和长句偏弱（见 RESEARCH 第 4 节的例子）。更好的本地方案是 Hy-MT2-1.8B（Apache-2.0，462MB），可以做成可选的「高质量」档。
- **中译英**：简中→英的 Bergamot 模型约 70MB，还没测。同一时刻只能有一个 Bergamot 引擎（上游的日志器是全局的），要两个方向就得在 C++ 侧让两个模型共用一个 `AsyncService`。

## 新电脑上手

1. 要装的：
   - Rust stable（MSVC 工具链）。
   - Visual Studio Build Tools 2022，带"使用 C++ 的桌面开发"。编 Bergamot、`tools/bench` 和原型都要用，脚本会用 vswhere 找。
   - git（编 Bergamot 时拉源码）。
   - Node。
   - Cursor 和它的命令行 `cursor-agent`，并且已登录。
   - 可选：`gh`。
   - Edge 是系统自带的，生成测试图用。
2. 准备模型（不进仓库，OCR 约 21MB、Bergamot 约 52MB）：

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File tools\fetch-models.ps1
   ```

   有 MiniTranslate 的话，可以加 `-Source <MiniTranslate>\ocr` 直接用里面的两个 tar 包，不用下载 OCR 模型。
3. 编 Bergamot 的 DLL（第一次要下载约 100MB 源码，放在 `deps/`）：

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File tools\build-bergamot.ps1
   ```

   没有 DLL 或模型时，`crates/mt` 的测试会跳过，不算失败。
4. `cargo build`、`cargo test --release`。第一次编译 `ocr` 会从 `cdn.pyke.io` 下载约 31MB 的 ONNX Runtime 静态库（自动校验）。
5. 确认 Grok 能用：

   ```powershell
   cursor-agent --list-models
   ```

   列表里要有 `grok-4.7-high-fast`。
6. 路径不一样的地方：
   - MiniTranslate 在这台机器上是 `D:\Code\MiniTranslate`，家里可能在别处。只有移植排版代码和 `-Source` 时用得到。
   - `research/RESEARCH.md` 第 1–3 节的数字是在 Ryzen 7 6800H（3200×2000，没有大小核）上测的，第 4 节翻译的数字是在 i5-13400（6 大核 + 4 小核）上测的。比较时要在同一台机器上前后对比。
