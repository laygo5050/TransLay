# 0003 报告

状态：完成

## 改动
- tools/bench/popup_bench.cpp：新建。从 `research/prototypes/measure.cpp` 复制，只改了启动和退出 TransLay、热键改为 Win+Shift+A、去掉截图工具对比，以及因此要改的参数。
- tools/bench/common.h：新建。从 `research/prototypes/common.h` 原样复制。
- tools/bench/build.cmd：新建。找不到 cl 就调用 vcvars64.bat，产物在 `tools/bench/out/`，失败时非 0 退出。
- tools/e2e.ps1：新建。逐步打印 PASS/FAIL，补了单实例、前台窗口和剪贴板尺寸检查。

## 运行过的命令和结果
- `cargo build --release` → 成功。`Finished release profile [optimized] target(s) in 0.08s`
- `tools\bench\build.cmd` → 成功，退出码 0。vcvars 提示 `vswhere.exe` 不在 PATH，随后仍初始化了 x64 环境并链出 `out\popup_bench.exe`。
- `powershell -NoProfile -STA -File tools\e2e.ps1` → 成功，退出码 0。8 行全是 PASS，剪贴板 `961x501`。
- `popup_bench.exe target\release\translay.exe 5` → 成功，退出码 0。`hot: 5 ok, 0 missed`
- `popup_bench.exe target\release\translay.exe 3 cold` → 成功，退出码 0。`cold: 3 ok, 0 missed`
- 两次测速结束后查进程 → 没有 translay。

## 验收标准逐条核对
- 标准 1：满足。`build.cmd` 退出码 0，生成 `tools\bench\out\popup_bench.exe`。
- 标准 2：满足。e2e 对 release 跑了 1 次，`SUMMARY pass=8 fail=0`，退出码 0。第 5 步剪贴板 `961x501`，与 DPI 感知读到的主屏 `3200x2000` 算出的选区一致。第 7 步前台类名是 `Chrome_WidgetWin_1`（chrome.exe），不是开始菜单或搜索。
- 标准 3：满足。热启动 5 轮、冷启动 3 轮都没有 missed。汇总原文：

```
=== SUMMARY (ms from trigger to DWM present of first dimmed frame) ===
hot: 5 ok, 0 missed
  first change   : median 13.9  p90 17.6  min 6.9  max 17.6 ms
  fully displayed: median 13.9  p90 17.6  min 6.9  max 17.6 ms
```

```
=== SUMMARY (ms from trigger to DWM present of first dimmed frame) ===
cold: 3 ok, 0 missed
  first change   : median 184.4  p90 184.8  min 168.8  max 184.8 ms
  fully displayed: median 184.4  p90 184.8  min 168.8  max 184.8 ms
```

- 标准 4：满足。热启动输出后没有 translay 进程；冷启动结束打印 `NO_TRANSLAY`。
- 标准 5：满足。相对 `measure.cpp` 的 diff 是：参数改为 `<exe> <轮数> [cold]`，热启动等主窗口后再等 1 秒，冷启动用 `<exe> --show` 且计时从 CreateProcess 开始，结束用 `WM_COMMAND / ID_EXIT`（最多 3 秒，否则结束进程），热键换成 Win+Shift+A，去掉 SnippingTool 和交替对比。取样点、变暗超过 10、settled、`Stats` 的代码没有改。`common.h` 与原型无差异。

## 问题和不确定的地方
- 本机有 2 块显示器，虚拟桌面 5760×2000。鼠标绝对坐标没有加 `MOUSEEVENTF_VIRTUALDESK`，落在主屏上；e2e 实际剪贴板就是 961×501。
- 汇总里 settled 和 first 相同，是因为变暗的第一帧就已经到最终亮度（热启动每轮 1–2 帧，冷启动 3 帧）。判定算法没改。
