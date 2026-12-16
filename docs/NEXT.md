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

现在的程序能做的：常驻托盘，按 Win+Shift+A 弹出冻结的暗屏，框选后回车、双击或右键复制图片到剪贴板。**OCR 库已经写好、测完，但还没接进主程序；翻译一点还没做。**

## 下一步（建议顺序）

### 1. Bergamot 翻译实测（RESEARCH.md 待办 2、3）

最大的未知数，影响整体架构，建议先做。

- Bergamot（Firefox 离线翻译用的引擎）是 C++ 库。要定的事：
  - 怎么在 Windows 上构建：预编译还是自己编；
  - 怎么接进 Rust：包一层 C 接口；
  - 体积。
- 用英→简中模型（约 52MB）测：单句、段落的速度，内存，译文质量。质量和 Google 对比。可以用 `crates/ocr/testdata/cases.json` 里的英文句子当输入。
- 查 Bergamot 模型和混元模型的许可证。

### 2. OCR 接进主程序（先做简单版）

做法和数据见 `research/RESEARCH.md` 第 3 节。

- **拆接口**：`ocr::Engine` 拆成"检测"和"识别若干矩形"两个接口，第 3 步的提前计算要用。
- **检测缩放按 DPI 定**：先缩到相当于 100% 缩放的大小（比例 96/dpi），再限制最长边约 1920。
- **线程**：OCR 放在后台线程，不能卡住主线程的消息循环和遮罩。
- **模型生命周期**：按热键后才加载（约 200ms），空闲几分钟后整个释放（引擎会占几百 MB）。
- **先做一个最小的出口**：比如框选后按某个键，把识别出的文字复制到剪贴板。交互要先和用户商量。
- **发布依赖**：`MSVCP140.dll`、`VCRUNTIME140_1.dll` 要放在 exe 旁边；模型目录放在哪里也要定。

### 3. 提前计算

按热键后先对鼠标所在屏幕做整屏检测。拖选区时，已经完整框进来的行就开始识别，松手时只剩被选区边缘切到的行要补。目标是松手后很快出结果。

### 4. 排版

移植 MiniTranslate 的 `ocr-layout.mjs`（合并段落、补行首行尾漏字、判断对齐和强调色）和 `ocr-worker.js` 的背景取色。

属于关键部分，Claude 自己做。

### 5. 译文显示和工具栏

- 译文显示在原位或选区旁边。
- 工具栏：复制图片、复制文字、保存、钉在屏幕上。

### 6. Google 在线翻译（可选的升级）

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

## 新电脑上手

1. 要装的：
   - Rust stable（MSVC 工具链）。
   - Visual Studio Build Tools，带"使用 C++ 的桌面开发"。只有 `tools/bench` 和原型要用，脚本会用 vswhere 找。
   - Node。
   - Cursor 和它的命令行 `cursor-agent`，并且已登录。
   - 可选：`gh`。
   - Edge 是系统自带的，生成测试图用。
2. 准备 OCR 模型（不进仓库，约 21MB）：

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File tools\fetch-models.ps1
   ```

   有 MiniTranslate 的话，可以加 `-Source <MiniTranslate>\ocr` 直接用里面的两个 tar 包，不用下载。
3. `cargo build`、`cargo test --release`。第一次编译 `ocr` 会从 `cdn.pyke.io` 下载约 31MB 的 ONNX Runtime 静态库（自动校验）。
4. 确认 Grok 能用：

   ```powershell
   cursor-agent --list-models
   ```

   列表里要有 `grok-4.7-high-fast`。
5. 路径不一样的地方：
   - MiniTranslate 在这台机器上是 `D:\Code\MiniTranslate`，家里可能在别处。只有移植排版代码和 `-Source` 时用得到。
   - `research/RESEARCH.md` 里的数字都是在测试机（Ryzen 7 6800H，3200×2000）上测的。换机器后测速数字会不同，比较时要在同一台机器上前后对比。
