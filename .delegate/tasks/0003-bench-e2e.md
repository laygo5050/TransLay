# 0003 弹出测速工具和端到端测试脚本

## 背景

TransLay 是 Rust 写的常驻截图工具（`crates/translay/`，架构见 `docs/ARCHITECTURE.md`）。按 Win+Shift+A 弹出变暗的截屏遮罩，可以拖动框选：回车或双击选区会把选区图片复制到剪贴板并关闭遮罩；右键在有选区时清除选区，没有选区时关闭遮罩；Esc 关闭遮罩。托盘菜单的命令通过 `WM_COMMAND` 发给主窗口（类名 `TransLay.Main`，标题 `TransLay`），命令 ID 见 `tray.rs`。debug 版的日志打到 stderr。

调研阶段的测速原型是 `research/prototypes/measure.cpp`（依赖 `common.h`），测的是"按下热键 → DWM 显示第一帧变暗画面"的时间，用 DXGI 桌面复制的帧时间戳计时。现在要拿它测 TransLay 本身。

**本任务允许、也需要模拟键盘和鼠标输入，会弹出全屏遮罩。** 但每次运行都要尽量短，见下面的运行要求。

## 要做的事

### 1. 测速工具 `tools/bench/popup_bench.cpp`

- 以 `research/prototypes/measure.cpp` 为基础复制一份过来，`common.h` 也复制到 `tools/bench/`。**改动越少越好**，计时和判定逻辑（取样点、"变暗超过 10 算第一帧"、settled 的算法、统计方式）保持不变。原型目录里的文件不要动。
- 用法：`popup_bench.exe <translay.exe 的路径> <轮数> [cold]`
  - **热启动（默认）**：工具开始时自己启动 TransLay，等到 `FindWindowA("TransLay.Main", "TransLay")` 找得到为止，再额外等 1 秒。每一轮发送 Win+Shift+A，测量，然后发 Esc。全部结束后给主窗口 `PostMessage(WM_COMMAND, ID_EXIT)` 让它退出，最多等 3 秒，不退就结束进程。
  - **冷启动（`cold`）**：每一轮先确认没有 TransLay 在运行，然后用 `<路径> --show` 启动它，从 CreateProcess 开始计时。测完发 Esc，再像上面一样让它退出。
- 去掉和系统截图工具（Win+Shift+S、SnippingTool）对比的部分，只测 TransLay。汇总输出的格式保持原样。
- 新建 `tools/bench/build.cmd`，规则同 `research/prototypes/build.cmd`：找不到 cl 就调用 vcvars64.bat，产物放进 `tools/bench/out/`，失败时以非 0 退出。

### 2. 端到端测试脚本 `tools/e2e.ps1`

- **参考** `.delegate/tmp/smoke-reference.ps1`：这是 Claude 验收 0002 时用的冒烟脚本，已经在本机跑通，下面的第 3、5、6、7、8 步它都覆盖了。里面 `INPUT` 结构体的内存布局（x64 下联合体偏移量为 8）是对的，直接沿用。你要做的是把它整理成正式的测试脚本：逐步判定 PASS/FAIL，补上单实例检查，改进前台窗口和剪贴板的判定。
- 已知的坑：用 `Start-Process -PassThru` 启动的进程，要在它退出之前先读一次 `$p.Handle`，退出后 `$p.ExitCode` 才有值。
- 本机主显示器的物理分辨率是 3200×2000（缩放 200%），DPI 不感知的 PowerShell 看到的是 1600×1000。从 (30%, 30%) 拖到 (60%, 55%)，剪贴板里应该是 961×501 左右，可以拿它核对你的计算。
- 参数：`-Exe <translay.exe 路径>`，默认 `target\release\translay.exe`。
- 用 `Add-Type` 内嵌 C#，通过 `SendInput` 模拟键盘和鼠标。鼠标用绝对坐标（`MOUSEEVENTF_ABSOLUTE`，0–65535 归一化），这样不受 DPI 缩放影响。
- 每一步打印一行 `PASS` 或 `FAIL` 加说明，最后打印汇总，有任何 FAIL 时退出码为 1。
- 步骤：
  1. 启动 TransLay（stderr 重定向到日志文件），等主窗口出现。
  2. 单实例：再启动一个，它应在 2 秒内以退出码 0 结束。
  3. 发送 Win+Shift+A：遮罩窗口（类名 `TransLay.Overlay`，标题 `TransLay`）应变为可见，并且是前台窗口。
  4. **只有第 3 步通过才能继续发鼠标输入**，否则跳过第 4、5 步并记 FAIL，避免在用户桌面上乱拖。
  5. 从屏幕的 (30%, 30%) 拖到 (60%, 55%)，按回车。遮罩应关闭，剪贴板里应有图片，宽高与按屏幕物理分辨率算出的选区一致，允许 ±2 像素误差。物理分辨率用 DPI 感知的方式获取，不能拿到缩放后的值。用 `System.Windows.Forms.Clipboard` 读剪贴板。
  6. 再按一次热键，拖一个选区后按右键：遮罩仍可见（选区被清除）。再按一次右键：遮罩关闭。
  7. 再按一次热键，按 Esc：遮罩关闭，前台窗口不是开始菜单或搜索界面。打印前台窗口的类名，供人判断。
  8. 给主窗口发 `WM_COMMAND, ID_EXIT`：进程应在 2 秒内以退出码 0 退出。
- 无论成败，脚本结束时都要确保自己启动的 TransLay 进程已经退出（用 try/finally）。
- 脚本开头用注释说明：运行时会弹出遮罩、移动鼠标、**覆盖剪贴板内容**，运行期间不要操作电脑。

## 运行要求

- 先 `cargo build --release`。
- e2e 只跑 1 次。
- 测速：热启动 5 轮（`popup_bench.exe target\release\translay.exe 5`），冷启动 3 轮（加 `cold`）。**不要跑更多轮**，完整测量由 Claude 验收时自己跑。

## 不要做

- 不要修改 `crates/` 下的任何文件。如果发现 TransLay 本身有 bug，停下来写进报告，附上复现步骤和日志。
- 不要修改 `research/` 下的任何文件。

## 验收标准

1. `tools\bench\build.cmd` 编译成功，退出码 0。
2. `tools\e2e.ps1` 对 release 版跑一次，全部 PASS，退出码 0。
3. 热启动 5 轮、冷启动 3 轮都有数据，没有 missed。报告里贴出两段汇总输出原文。
4. 运行结束后没有残留的 translay 进程。
5. `popup_bench.cpp` 相对 `measure.cpp` 的改动只涉及启动和退出 TransLay、换热键、去掉截图工具对比这几处。

## 报告

写到 `.delegate/reports/0003-bench-e2e.md`，格式见 `.delegate/RULES.md`。
