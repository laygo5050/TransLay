# 0002 托盘图标、单实例、复制到剪贴板

## 背景

TransLay 是 Rust 写的常驻截图工具，代码在 `crates/translay/src/`，架构见 `docs/ARCHITECTURE.md`。先读这两处，以及 `app.rs`、`overlay.rs`、`capture.rs`、`clipboard.rs`。

现在的状态：按 Win+Shift+A 能弹出遮罩、框选；按回车会调用 `clipboard::copy_image`，但它还只是占位，返回 `E_NOTIMPL`。程序没有托盘图标，也没有办法正常退出，重复启动会出现两个进程。

## 要做的事

### 1. `clipboard.rs`：实现 `copy_image(owner: HWND, img: &Image) -> Result<()>`

- 把图像以 `CF_DIB` 格式放上剪贴板，替换原有内容。`Image` 的格式见 `capture.rs` 的注释（BGRA，行紧挨着，alpha 恒为 255）。
- DIB 格式：`BITMAPINFOHEADER`，biSize=40、biPlanes=1、biBitCount=32、biCompression=BI_RGB、biSizeImage=宽×高×4。**biHeight 用正数（自下而上）**：DIB 的第一行是图像的最后一行。不要用负高度，很多程序处理不好。
- 把"`Image` → DIB 字节"写成一个单独的纯函数（比如 `fn build_dib(img: &Image) -> Vec<u8>`），`copy_image` 调用它。这样不碰剪贴板也能做单元测试。
- 打开剪贴板可能因为别的程序正占着而失败：最多重试 10 次，每次间隔 10ms。打开以后不论成败都要 `CloseClipboard`。
- 用 `GlobalAlloc(GMEM_MOVEABLE)` 分配内存。`SetClipboardData` 成功后内存归系统所有；失败了要自己 `GlobalFree`。
- 可能要在 `crates/translay/Cargo.toml` 里加 windows 特性，比如 `Win32_System_DataExchange`、`Win32_System_Memory`、`Win32_System_Ole`（`CF_DIB` 在这里）。只加用得到的。

### 2. 新建 `tray.rs`：托盘图标和菜单

- 图标先用系统默认的 `LoadIconW(None, IDI_APPLICATION)`，以后再换正式图标。提示文字：`TransLay - Win+Shift+A 截图`。
- 用 `Shell_NotifyIconW` 添加图标，回调消息用 `app.rs` 里新定义的 `WM_APP_TRAY = WM_APP + 2`，发给主窗口。用 `NIM_SETVERSION` 设成 `NOTIFYICON_VERSION_4`。
- 左键单击图标（`NIN_SELECT` / `NIN_KEYSELECT`）：效果和按热键一样，弹出遮罩。
- 右键（`WM_CONTEXTMENU`）：在鼠标位置弹出菜单，两项加一条分隔线：
  - `截图	Win+Shift+A`（命令 ID `ID_CAPTURE`）
  - 分隔线
  - `退出 TransLay`（命令 ID `ID_EXIT`）
- 弹菜单要按经典做法：先 `SetForegroundWindow(主窗口)`，`TrackPopupMenu` 之后 `PostMessageW(主窗口, WM_NULL)`。`TrackPopupMenu` 不要加 `TPM_RETURNCMD`，让菜单命令以 `WM_COMMAND` 发到主窗口。
- Explorer 重启后图标会消失：用 `RegisterWindowMessageW("TaskbarCreated")` 拿到消息号，主窗口收到它时重新添加图标。
- `Tray` 实现 `Drop`，用 `NIM_DELETE` 删除图标。
- 托盘添加失败不应导致程序退出：打日志，继续运行。
- 打日志：添加成功打印 `[tray] icon added`，删除时打印 `[tray] icon removed`。

### 3. `app.rs`：接入托盘和退出

- `App` 加一个 `tray: Option<Tray>` 字段，在 `run()` 里建好主窗口之后创建。
- `main_proc` 新增处理：
  - `WM_APP_TRAY`：交给 tray 处理。
  - TaskbarCreated 消息：重新添加图标。
  - `WM_COMMAND`：`ID_CAPTURE` 和热键走同一条路（`App::on_hotkey`）；`ID_EXIT` 调用 `PostQuitMessage(0)`。
- 现有的热键、遮罩、`WM_DISPLAYCHANGE` 逻辑不要改。

### 4. 单实例

- 在 `run()` 最开始，在其他初始化之前，用 `CreateMutexW` 创建名为 `Local\TransLay.SingleInstance` 的互斥量。如果 `GetLastError()` 是 `ERROR_ALREADY_EXISTS`，说明已经在运行：打印 `[app] already running`，直接返回 `Ok(())`（退出码 0），什么都不弹。
- 互斥量句柄要一直持有到 `run()` 结束。

## 不要做

- **不要模拟按键或鼠标，不要触发遮罩**（不要发送 Win+Shift+A，也不要给主窗口发 `WM_APP_HOTKEY` 或 `ID_CAPTURE`）。遮罩、框选和剪贴板的端到端测试由 Claude 验收时自己做。
- 不要改 `hotkey.rs`、`capture.rs`、`overlay.rs`。如果发现非改不可，停下来写进报告。
- 不要换 windows crate 的版本，也不要加别的依赖。

## 验收标准

1. `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo build --release` 全部通过，零警告。现在的两条"字段未使用"警告在接好托盘和剪贴板后应该消失，不许用 `#[allow]` 压掉。
2. `cargo test` 通过，并且有覆盖 `build_dib` 的单元测试：用 2×2、四个像素颜色各不相同的图像，检查头部各字段（biSize=40、biWidth=2、biHeight=2、biPlanes=1、biBitCount=32、biCompression=BI_RGB、biSizeImage=16）、总长度为 56 字节，以及行序（DIB 的第一行是图像的第二行）。
3. 单实例：启动 `target\debug\translay.exe`，等日志出现 `ready`，再启动一个。第二个在 2 秒内退出，退出码 0，日志里有 `already running`；第一个仍在运行。
4. 退出：用 `FindWindowW("TransLay.Main", "TransLay")` 找到主窗口，给它 `PostMessageW(WM_COMMAND, ID_EXIT, 0)`，进程应在 2 秒内退出，退出码 0，日志里有 `[tray] icon removed`。
5. 测试结束时，你启动过的 translay 进程必须都已退出。

## 报告

写到 `.delegate/reports/0002-tray-clipboard.md`，格式见 `.delegate/RULES.md`。另外列出单实例和退出测试里每个进程的退出码和日志关键行。
