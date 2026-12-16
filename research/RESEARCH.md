# TransLay 前期调研与实测（2026-12-14）

TransLay 是一个 Windows 桌面截图翻译工具，同时可以当普通截图工具用。目标是弹出快、启动快、翻译快、体积小。本文汇总立项前的调研和实测，原型代码在 [prototypes/](prototypes/)，原始测量结果在 [results/](results/)。

调研时参考了作者的浏览器翻译插件 MiniTranslate（`D:\Code\MiniTranslate`），它已有本地图片 OCR 和 Google 机器翻译。

## 测试机

AMD Ryzen 7 6800H，核显 AMD Radeon，屏幕 3200×2000、90Hz，Windows 11 Pro。网络经 sing-tun 代理（TUN 模式）。

## 1. 弹出速度：常驻程序 vs 系统截图

计时从程序模拟按下热键开始，到 DWM 显示第一帧变暗画面为止，时间取自 DXGI Desktop Duplication 的帧时间戳，精度到一帧（约 11ms）。白屏背景，两种热键交替测试。

| 单位：毫秒 | 热启动中位数（p90） | 冷启动中位数 |
|---|---:|---:|
| Win+Shift+S（系统截图工具 11.2609） | 249（284） | 385 |
| 常驻原型 [proto.cpp](prototypes/proto.cpp) | **30.5（34.8）** | 168 |

- 截图工具的冷启动：每轮先结束 SnippingTool 进程再按热键。原型的冷启动：从启动 exe 到显示遮罩。两边的系统文件缓存都是热的，开机后第一次会更慢。
- 原型的做法：启动时就建好 D3D11 设备、DXGI 截屏、FLIP_DISCARD 交换链和置顶的隐藏窗口；按热键后抓一帧（约 0.2ms），显示窗口（约 6–7ms），用着色器画出变暗的画面并 Present。
- 原型冷启动约 168ms，其中初始化约 120–145ms，主要是创建 D3D 设备，所以必须常驻后台。
- 最开始用 GDI/GDI+ 测过，截全屏很慢，锁屏或切换桌面时还会报错，结果作废。不要用 GDI 截全屏。

## 2. 快捷键 Win+Shift+A

- `RegisterHotKey` 返回失败，错误 1409（快捷键已被注册）。Win+字母几乎全被系统预留（26 个只有 J、Y 能注册）；Win+Shift+字母里被占用的是 A C F M P R S T V W；Ctrl+Alt+字母只有 W 被占用。
- 实际按 Win+Shift+A 什么都不会发生，说明是 Windows 预留的，不是某个程序在用。
- **低级键盘钩子（`WH_KEYBOARD_LL`）可以截获它**，见 [hooktest.cpp](prototypes/hooktest.cpp)：实测按了 61 次全部抓到。吞掉 A 的按下和松开，再发送一个空按键 VK 0xE8，松开 Win 时开始菜单就不会弹出（实测没有弹出）。
- 实现要求：先尝试 `RegisterHotKey`，失败了再用钩子；钩子回调里只发消息给主线程就返回，否则系统会让按键变卡，甚至自动移除钩子；前台是以管理员身份运行的窗口时，普通权限的钩子收不到按键。

## 3. OCR

推荐 **PP-OCRv5 mobile（检测 + 识别）+ 原生 ONNX Runtime CPU**，可以参考 RapidOCR 的实现，文字检测的后处理自己写，不需要 OpenCV。

MiniTranslate 里同样的模型在浏览器 WASM 里跑：检测模型 4.8MB，识别模型 16.7MB，WASM 运行库 25MB，OpenCV.js 约 11MB。浏览器里冷启动 3.0–4.7 秒，每张图 CPU 识别 0.27–1.55 秒，WebGPU 识别 0.06–0.26 秒。原生运行应该快很多，但**还没实测**。

提速思路：
- 选区很矮（单行文字）时跳过检测，直接识别
- 检测的最长边从 960 降到 640–736，具体取多少要用测试图验证
- 为每种语言用单独的识别模型，再用 int8 量化，量化后要重新核对准确率
- 按热键时就开始加载模型，框选的那段时间正好用来预热

备选：Windows 自带的 `Windows.Media.Ocr`，不增加体积，但需要系统装好语言包，识别质量一般。

MiniTranslate 里的 `ocr-layout.mjs` 负责合并段落、补行首行尾漏字、判断对齐方式和强调色，`ocr-worker.js` 里有背景取色算法。这两部分逻辑都可以移植过来。

## 4. 翻译

| 方案 | 大小（已核实） | 特点 |
|---|---:|---|
| **Firefox Bergamot 英→简中（推荐默认）** | 约 52MB（模型 43.8MB） | 用 int8 和 SIMD 在 CPU 上跑，专为离线设计；简中→英约 55MB |
| Opus-MT en-zh（现成的 CTranslate2 版） | 155.5MB | 自己转成 int8 估计约 80MB |
| 混元 Hy-MT2-1.8B 1.25bit | 462MB | 可作为「高质量」档；需要 llama.cpp 的新 PR 才能运行 |
| 混元 Hy-MT1.5-1.8B Q4_K_M | 1.13GB | |
| Google 免费接口 `translate.googleapis.com/translate_a/single?client=gtx` | 0 | 准确度最高，但需要联网 |

- Bergamot 的速度、内存和译文质量还**没有实测**。估计翻译一次几十毫秒，内存约 100–200MB。模型的许可证也还没查。
- Google 接口今天实测：首次请求 6.1 秒，之后 0.43 和 0.61 秒；短时间连发后 39 次全部被限流（429）；后来又出现 10 秒连不上。结论：不能只靠 Google，只适合作为可选的在线翻译。
- MiniTranslate 以前在远程 T4 上用过 Hy-MT3-7B，太重，后来删掉了。

## 5. 架构建议

- **程序形态**：开机启动、常驻托盘，后台进程很小，主体用 Rust 或 C++。界面可以考虑 Tauri 2，但遮罩层用原生 D3D 窗口实现，弹出速度才有保证。
- **流程**：Win+Shift+A → 30ms 内显示冻结的暗屏 → 框选 → 自动 OCR 加本地翻译（目标 0.1–0.3 秒）→ 译文显示在选区旁边或原位 → 工具栏：复制图片 / 复制文字 / 保存 / 钉在屏幕上。
- **按下热键时就并行做准备**：加载 OCR 和翻译模型，预先连上 Google，这样框选的 0.5–1 秒不会浪费。
- **译文分两步出**：先显示本地 Bergamot 译文，Google 结果到了再替换；Google 失败、被限流或超时就只保留本地译文。一张截图只发一个请求。
- **内存**：按热键时加载模型，空闲 5–15 分钟后卸载，平时后台只是一个很小的进程。
- **体积目标**：程序约 5MB、ONNX Runtime 10–15MB、OCR 模型约 21MB、Bergamot 约 52MB，合计约 90MB；如果做中英互译，约 145MB。

## 6. 待办 / 未验证

1. 原生 ONNX Runtime 跑 PP-OCRv5 的速度，以及和 Windows 自带 OCR 的速度、准确率对比（用 MiniTranslate 的四张测试图）
2. Bergamot 原生版的速度、内存和译文质量，和 Google 对比
3. 查 Bergamot 模型、混元模型、PP-OCR 的许可证
4. ~~多显示器、每块屏幕缩放比例不同时的处理~~ 已做（2026-12-15），做法见 docs/ARCHITECTURE.md 的"多显示器"。两块显卡、HDR 还没在真机上验证
5. Present 偶尔要等约 20ms，可以试试可等待交换链或 DirectComposition

## 原型代码说明

| 文件 | 作用 | 编译 |
|---|---|---|
| `prototypes/proto.cpp` + `common.h` | 常驻弹出原型，热键 Ctrl+Alt+Shift+Q，加 `--show` 参数则启动后立刻弹出 | `cl /O2 /EHsc /std:c++17 proto.cpp` |
| `prototypes/measure.cpp` | 测弹出延迟：`measure.exe 20` 测热启动，`measure.exe 10 cold` 测冷启动 | 同上 |
| `prototypes/hooktest.cpp` | 用低级键盘钩子截获 Win+Shift+A，运行 120 秒 | `cl /O2 hooktest.cpp` |
| `prototypes/google-latency.mjs` | Google 接口测速（请求太密会被 429） | `node google-latency.mjs` |

可以用 `build.cmd` 一键编译以上三个 C++ 文件，产物在 `out/`。

MSVC 在 `D:\VS\BuildTools`，编译前先运行 `D:\VS\BuildTools\VC\Auxiliary\Build\vcvars64.bat`。这台机器上也装了 Rust（cargo）和 Node。
