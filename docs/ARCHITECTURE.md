# TransLay 架构

## 技术栈（2026-12-15 定）

**Rust + `windows` crate（0.62）直接调用 Win32 / D3D11 / DXGI，不用 Tauri。**

- **为什么不用 Tauri**：最影响体验的部分（30ms 弹出遮罩、框选、在原位显示译文）都必须用原生 D3D 画，Tauri 帮不上忙。反过来，它会常驻 WebView2 进程（几十 MB 内存），还会带来第二套事件循环，和低级键盘钩子、自己的消息循环搅在一起。以后要做设置窗口这类不在关键路径上的界面，再单独评估（按需启动 WebView2 或原生控件）。
- **为什么选 Rust 不选 C++**：
  - 原型只有约 250 行 C++，移植成本很低。
  - `windows` crate 覆盖全部 Win32 / D3D11 / DXGI 接口。ONNX Runtime 有成熟的 `ort` crate。
  - cargo 管依赖和构建，比 CMake + vcpkg 省事。
  - 编译器能挡住一大类内存错误，委托给 Grok 写的代码也更容易审查。
  - Bergamot 是 C++ 库，以后用 C 接口包一层再链接进来，选 C++ 也一样要处理它的构建。
- **`windows` crate 用 0.62**：本机 cargo 缓存里就有，可以直接查源码核对签名。最新的 0.101 没有必要追。

## 进程和线程

一个常驻进程，没有控制台窗口（debug 构建保留控制台，方便看日志）。

| 线程 | 职责 |
|---|---|
| 主线程 | 隐藏的主窗口 `TransLay.Main`（收热键、托盘、`WM_DISPLAYCHANGE`）、遮罩窗口 `TransLay.Overlay`、D3D 绘制，全部在一个消息循环里 |
| 钩子线程 | 只装 `WH_KEYBOARD_LL` 钩子并跑空消息循环。回调里只给主窗口 `PostMessage` 就返回 |

程序状态放在主线程的 `thread_local` 里（`app::with_app`）。窗口过程被重入时拿不到状态，就交给 `DefWindowProc`。

## 模块（`crates/translay/src/`）

| 文件 | 作用 |
|---|---|
| `main.rs` | 入口，启动失败时弹窗报错 |
| `app.rs` | 主窗口、消息循环、程序状态，显示器变化时重建遮罩 |
| `hotkey.rs` | Win+Shift+A：先试 `RegisterHotKey`，失败了再改用低级键盘钩子。吞掉 A，补发 VK 0xE8，防止弹出开始菜单 |
| `capture.rs` | D3D11 设备 + DXGI 桌面复制，抓帧到 GPU 纹理，按选区读回 CPU（`Image`，BGRA） |
| `overlay.rs` | 遮罩窗口、FLIP_DISCARD 交换链、着色器，处理框选交互 |
| `clipboard.rs` | 把 `Image` 放上剪贴板 |
| `tray.rs` | 托盘图标和菜单 |

## 弹出流程

热键 → `Overlay::show`：

1. 抓一帧（`AcquireNextFrame(0)`，画面没变就沿用上一帧）。
2. 在隐藏状态下先画一帧。
3. 显示窗口，抢前台（失败时用 `AttachThreadInput` 兜底）。
4. 再画一帧。

D3D 设备、交换链、着色器都在启动时建好，启动时还会预热一次。

框选交互：

- 左键拖动：框选，选区外变暗，选区画边框。
- 回车或双击选区：复制选区图片并关闭。
- 右键：有选区时清除选区，没有时关闭遮罩。
- Esc：关闭遮罩。

## 目前的限制

- 只支持主显示器（RESEARCH.md 待办 4）。
- 遮罩常驻占用约 3 张屏幕大小的显存/共享内存：2 张交换链缓冲 + 1 张截屏纹理，3200×2000 时约 75MB。以后可以空闲时释放。
- 前台是以管理员身份运行的窗口时，钩子收不到按键。
