# 0004 报告

状态：完成

## 改动
- tools/e2e.ps1：修改。空闲检查、物理坐标、测试台、多屏遮罩和剪贴板比对、显示变化步骤。
- tools/bench/popup_bench.cpp：修改。开始前空闲检查；每轮热键前把鼠标移到被测显示器中心；多打印一行显示器信息。计时和判定未改。

## 运行过的命令和结果
- `cargo build --release` → 成功。`Finished release profile [optimized] target(s) in 0.21s`
- `tools\bench\build.cmd` → 成功，退出码 0。vcvars 提示 `vswhere.exe` 不在 PATH，随后仍链出 `out\popup_bench.exe`。
- 解析 `tools\e2e.ps1` → 成功。PowerShell 5.1 `ParseFile` 无错误；34959 字节，无 BOM，无非 ASCII。
- `powershell -NoProfile -STA -File tools\e2e.ps1`（第 1 次）→ 退出码 2。`SKIP user is using the computer`
- 隔 60 秒后再跑一次 → 成功，退出码 0。`SUMMARY pass=13 fail=0 skip=0`
- `popup_bench.exe target\release\translay.exe 5` → 成功，退出码 0。`hot: 5 ok, 0 missed`
- `popup_bench.exe target\release\translay.exe 3 cold` → 成功，退出码 0。`cold: 3 ok, 0 missed`
- 结束后查进程和窗口 → 没有 translay，没有遮罩、测试台或测速白窗。

e2e 完整输出：

```
PASS 1 idle 86500ms
layout monitors=2 primary=(0,0)-(3200,2000) secondary=(3200,0)-(5760,1440) harness=(2500,100)-(3900,700) got=(2500,100)-(3900,700) placed=True
PASS 2 main window appeared, pid=8012
PASS 3 second instance exited in 2s, code=0, first still running=True
PASS 4 overlays=2 monitors=2 rects=True
PASS 5 visible=True primary-foreground=True class=TransLay.Overlay
PASS 6 closed=True clipboard=420x240 expected=420x240 match=100.0%
PASS 7 foreground=True class=TransLay.Overlay closed=True clipboard=420x240 expected=420x240 match=100.0%
PASS 8 closed=True clipboard=1321x141 expected=1321x141 match=100.0%
PASS 9 right-click keeps overlay=True, second closes=True
PASS 10 esc closed=True foreground-harness=True class=WindowsForms10.Window.8.app.0.2fc8c25_r8_ad1 exe=powershell.exe
PASS 11 posted=True rebuilt delta=1 overlays=2 monitors=2
PASS 12 visible=True closed=True rebuilt delta=1
PASS 13 WM_COMMAND ID_EXIT posted=True exited=True code=0
SUMMARY pass=13 fail=0 skip=0
```

测速汇总原文：

```
measured monitor (0,0)-(3200,2000), 2 monitor(s)
output 3200x2000 @ 90Hz, rounds=5
=== SUMMARY (ms from trigger to DWM present of first dimmed frame) ===
hot: 5 ok, 0 missed
  first change   : median 30.9  p90 35.3  min 28.9  max 35.3 ms
  fully displayed: median 30.9  p90 35.3  min 28.9  max 35.3 ms
```

```
measured monitor (0,0)-(3200,2000), 2 monitor(s)
output 3200x2000 @ 90Hz, rounds=3 cold
=== SUMMARY (ms from trigger to DWM present of first dimmed frame) ===
cold: 3 ok, 0 missed
  first change   : median 202.6  p90 207.6  min 198.4  max 207.6 ms
  fully displayed: median 202.6  p90 207.6  min 198.4  max 207.6 ms
```

## 验收标准逐条核对
- 标准 1：满足。`build.cmd` 退出码 0。`e2e.ps1` 可被 PowerShell 5.1 解析，ASCII、无 BOM。
- 标准 2：满足。第二次 e2e 13 步全 PASS，退出码 0。热启动 5 轮、冷启动 3 轮都是 0 missed。汇总原文见上。
- 标准 3：满足。结束后没有 translay 进程，测试台窗口已关闭。

## 问题和不确定的地方
- 第一次 e2e 因电脑未空闲以退出码 2 跳过，隔 1 分钟重试后通过。测速没有遇到退出码 2。
