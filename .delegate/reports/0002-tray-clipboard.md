# 0002 报告

状态：完成

## 改动
- crates/translay/src/clipboard.rs：修改。实现 `build_dib` 和 `copy_image`（CF_DIB、自下而上、打开失败重试 10 次），并加了 2×2 单元测试。
- crates/translay/src/tray.rs：新建。托盘图标、右键菜单、TaskbarCreated 时重新添加，Drop 时删除。
- crates/translay/src/app.rs：修改。启动时用 `Local\TransLay.SingleInstance` 做单实例；接入托盘、`WM_APP_TRAY`、`WM_COMMAND`（`ID_CAPTURE`=1 走 `on_hotkey`，`ID_EXIT`=2 退出）。
- crates/translay/src/main.rs：修改。声明 `mod tray`。
- crates/translay/Cargo.toml：修改。补上用到的 windows 特性：`Win32_System_DataExchange`、`Win32_System_Memory`、`Win32_System_Ole`、`Win32_UI_Shell`，以及 `CreateMutexW` 需要的 `Win32_Security`。

## 运行过的命令和结果
- `cargo test` → 成功。`clipboard::tests::build_dib_bottom_up_32bpp ... ok`，1 passed。
- `cargo fmt --check` → 成功，无输出。
- `cargo clippy --all-targets -- -D warnings` → 成功，无警告。
- `cargo build` → 成功，生成 `target\debug\translay.exe`。
- `cargo build --release` → 成功，约 23 秒。
- `.delegate/tmp/0002-test.ps1`（第一次）→ 失败。单实例那段已经过了，但脚本把 `wParam` 转成 `UIntPtr` 出错，finally 强制结束了第一个进程。
- 同一脚本（修好之后）→ 成功，退出码 0，输出见下面两条标准。

## 验收标准逐条核对
- 标准 1：满足。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo build --release` 都是退出码 0。没有用 `#[allow]`。
- 标准 2：满足。`cargo test` 通过。测试图 2×2、四色不同；断言 biSize=40、biWidth=2、biHeight=2、biPlanes=1、biBitCount=32、biCompression=BI_RGB、biSizeImage=16、总长 56，以及 DIB 第一行是图像第二行。
- 标准 3：满足。先启动 PID 13468，日志有 `ready`。再启动 PID 7424：28ms 内退出，退出码 0，日志是 `[app] already running`。此时 PID 13468 仍在运行。
- 标准 4：满足。`FindWindowW("TransLay.Main", "TransLay")` 得到 HWND 2098372，`PostMessageW(WM_COMMAND, 2, 0)` 返回 true。PID 13468 在 45ms 内退出，退出码 0。日志关键行：`[tray] icon added`、`[app] ready in 156.8ms, hotkey via low-level keyboard hook`、`[tray] icon removed`。
- 标准 5：满足。脚本打印 `ALL_EXITED`。结束后再查进程，没有 translay。

## 问题和不确定的地方
- `copy_image` 没有往真剪贴板放过图。任务单要求遮罩和剪贴板的端到端测试由验收来做。
- windows 0.62 没有 `NIN_KEYSELECT` 这个常量，按 shellapi.h 写成 `NIN_SELECT | NINF_KEY`。
- 第一次测试脚本崩溃时强制结束了 PID 21924，那次没有走到 `[tray] icon removed`。通知区域里如果还留着那个失效图标，鼠标移过去会消失。
