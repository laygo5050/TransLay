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
| 0009/0010 细节修复：属性条夹屏、Shift 实时预览、UTF-16 代理对、输入法候选框、`build-bergamot.ps1` `/utf-8` | `ee42f9e` |
| 提前计算（`ocr::Engine::detect`/`recognize_rects`、拖选区预识别）与屏幕贴图（`pin.rs`、托盘关闭贴图） | `bbb961b` |
| Google 在线翻译异步增强（`google.rs`、托盘开关）与便携发布打包（`tools/package.ps1`） | `c142733` |
| 内存优化：遮罩深度休眠 + Win+Shift 提前重建、抓帧跳过无画面帧（修唤醒黑屏）、OCR 检测后收缩内存池与识别免复制（0011）、DirectML 延迟加载、Bergamot 扩容步长（0012）、模型空闲 2 分钟释放、`[mem]` 日志、bench 的 sleep 模式 | `f9e1ed8` |
| 内存再压：检测内存池按需扩容（`ocr/src/arena.rs`）、检测输出放池子外面、翻译模型按需加载（只截图不加载）、两个模型分开计时释放、测量程序 `translay/examples/models_mem.rs` | 本次提交 |

现在的程序能做的：常驻托盘，按 Win+Shift+A 弹出冻结的暗屏（后台同步做整屏检测和拖选区提前识别），框选后选区旁边出现按钮栏：

- 「翻译」（或按 T）：先秒出本地 Bergamot 译文，若托盘开启了「在线增强翻译（Google）」则后台单请求异步无感替换；可切换原文，可复制文字（Ctrl+Shift+C）。
- 标注：R 矩形、E 椭圆、A 箭头、P 画笔、M 马赛克、X 文字（支持中文输入法候选框跟随与 emoji）；按住 Shift 实时预览正方形或圆；Ctrl+Z 撤销。
- 「钉住」（或 Ctrl+P）：把当前选区（含译文和标注）钉成置顶贴图窗口，支持左键拖动、光标锚点滚轮缩放、双击/Esc 关闭、右键菜单与托盘批量关闭。
- 「✓ 复制」、回车或 Ctrl+C：复制图片（带译文和标注）；Ctrl+S 保存 PNG；Esc 关闭。
- 发布打包：`tools/package.ps1` 生成免安装便携目录 `dist/TransLay/`（含 exe、Bergamot DLL、VC++ 运行库、OCR/MT 模型和第三方许可证）。

程序启动到就绪约 100–200ms。OCR 在弹出时就在后台加载，拖选区的工夫通常已经加载完；翻译模型等按翻译时才加载，隔 10 分钟以上的第一次翻译要多等约 0.2 秒，10 分钟内翻译过的话弹出时就提前加载。

内存：用的时候两个模型合计约 285MB 工作集（OCR 约 135MB、翻译约 150MB，只截图不翻译时没有翻译那份），各自空闲 2 分钟释放。遮罩收起 60 秒后深度休眠，任务管理器里只剩约 3MB；休眠后正常节奏按 Win+Shift+A 弹出仍是约 20ms（按下 Win+Shift 时就开始重建），三个键同时按下的最坏情况约 100ms。实测和做法见 ARCHITECTURE 的"深度休眠"和"内存"两节。

## 用户这几次提的要求（新会话照做）

- **很在意外观**：界面、按钮要好看。喜欢简洁，但该有的功能可以加。
- UI 怎么优化，**不要问用户、不要找用户确认，Claude 自己把控**。
- 分工：加个按钮这类小改动 Claude 自己做；耗 token 的大块功能写任务单交给 Grok（Claude 额度紧时更是这样）。
- 做完了就启动程序叫用户试用。带日志启动：先设环境变量 `TRANSLAY_LOG` 为 `.delegate\tmp\trial.log` 的完整路径，再运行 `target\release\translay.exe`。
- **内存要压到极致**（用户拿别的截图工具比过），但速度和识别、翻译效果不能明显变差。改动要实测内存和速度两头，日志里的 `[mem]` 行可以直接看。

## 下一步（建议顺序）

### 1. 等用户实机试用意向确认

所有核心功能已开发并自测通过，等待用户在真机上点击试用（快捷键 `Win+Shift+A`，或从 `dist/TransLay/translay.exe` 验证便携包），重点反馈：
- 真实网页/编辑器/UI 截图上的译文排版效果与按钮交互；
- 贴图窗口缩放、拖动、右键菜单体验；
- 是否需要把当前 `main` 分支提交推送到 GitHub（`origin/main`）。

### 零散的待查和优化

- **检测的瞬时内存峰值**：整屏检测（长边 1920）进行中那零点几秒，ONNX Runtime 内存池提交约 640MB，跑完马上收缩。再压只能分块检测（要处理跨块的框）或者自己用 ort-sys 注册按需扩容的内存池；都要实测速度和准确率。
- **检测前的缩小太慢**：面积平均整屏要约 46ms，可以改用 GPU 缩小（遮罩已经有这一帧的纹理）。
- **每次推理的固定开销**：约十几毫秒，原因还没查。
- **DirectML**：在核显上跑测速时显卡被系统重置了一次（887A0005），屏幕可能闪一下。**再试之前先问用户。** 现在是 `ocr` 的可选 feature `directml`（默认关），测速要 `cargo run -p ocr --release --features directml --example bench -- --backend dml`。
- **int8 量化**：识别模型量化后可能更快，但要 Python 工具链，量化后要重新核对准确率。
- **Present 偶尔要等约 20ms**：可以试可等待交换链或 DirectComposition。
- **多显示器还没验证的情况**：两块显卡、HDR。
- **Bergamot 加载时的工作集峰值**：约 296MB，稳定后约 170MB（提交内存已由 0012 从 395MB 降到 164MB）。峰值和扩容步长无关，可能是加载模型时的临时拷贝，还没查。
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

   没有 DLL 或模型时，`crates/mt` 的测试会跳过，不算失败。`deps/` 不进仓库，**拉到 `tools/build-bergamot.ps1` 有改动的提交后要重跑一次**，否则用的还是旧 DLL（例如没有 0012 补丁时私有提交多 230MB）。
4. `cargo build`、`cargo test --release`。第一次编译 `ocr` 会从 `cdn.pyke.io` 下载约 31MB 的 ONNX Runtime 静态库（自动校验）。
5. 确认 Grok 能用：

   ```powershell
   cursor-agent --list-models
   ```

   列表里要有 `grok-4.7-high-fast`。
6. 路径不一样的地方：
   - MiniTranslate 在这台机器上是 `D:\Code\MiniTranslate`，家里可能在别处。只有移植排版代码和 `-Source` 时用得到。
   - `research/RESEARCH.md` 第 1–3 节的数字是在 Ryzen 7 6800H（3200×2000，没有大小核）上测的，第 4 节翻译的数字是在 i5-13400（6 大核 + 4 小核）上测的。比较时要在同一台机器上前后对比。
