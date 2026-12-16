//! 程序主体：隐藏的主窗口接收热键和系统通知，所有窗口的消息循环都在主线程。

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_A, VK_CONTROL, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, Owned, Result, w};

use crate::hotkey::Hotkey;
use crate::overlay::{Overlay, TranslateRequest};
use crate::result::ResultWindow;
use crate::tray::{ID_CAPTURE, ID_EXIT, Tray, TrayEvent};
use crate::worker::{Job, Paragraph, Worker};

/// 低级键盘钩子线程发给主窗口的"热键按下"消息。
pub const WM_APP_HOTKEY: u32 = WM_APP + 1;
/// 托盘图标的回调消息。
pub const WM_APP_TRAY: u32 = WM_APP + 2;
/// 工作线程识别翻译完成，结果在 channel 里，消息本身不带数据。
pub const WM_APP_RESULT: u32 = WM_APP + 3;
/// 结果窗口失去激活或用户按 Esc，由主窗口销毁它。wParam 是要关的那个结果窗口。
pub const WM_APP_CLOSE_RESULT: u32 = WM_APP + 4;

const MAIN_CLASS: windows::core::PCWSTR = w!("TransLay.Main");

/// 显示设置变化后延迟重建遮罩用的定时器。
const TIMER_REBUILD: usize = 1;
/// 最后一次显示设置变化通知之后等这么久再重建。
const REBUILD_DELAY_MS: u32 = 1000;

pub struct App {
    hinst: HINSTANCE,
    pub main: HWND,
    /// 显示器变化后重建失败时为 None，下次按热键再试。
    pub overlay: Option<Overlay>,
    _hotkey: Hotkey,
    tray: Option<Tray>,
    result: Option<ResultWindow>,
    next_id: u64,
    pending: Option<u64>,
    /// 从按下 T 到译文显示出来的计时。
    translate_at: Option<(u64, Instant)>,
    worker: Worker,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// 在主线程上访问程序状态。窗口过程被重入时（比如 ShowWindow 同步发来的消息）拿不到，返回 None，
/// 调用方应交给 DefWindowProc 处理。
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn run() -> Result<()> {
    // 必须最先做。句柄留到 run 结束，一关就允许再启动一个。
    let _instance = unsafe {
        SetLastError(ERROR_SUCCESS);
        let handle = Owned::new(CreateMutexW(
            None,
            false,
            w!("Local\\TransLay.SingleInstance"),
        )?);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            eprintln!("[app] already running");
            return Ok(());
        }
        handle
    };
    disable_power_throttling();
    let t0 = Instant::now();
    unsafe {
        // 每个显示器独立 DPI：窗口坐标、鼠标坐标和截屏纹理都是物理像素，一一对应
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let main = create_main_window(hinst)?;
        let overlay = Overlay::new(hinst)?;
        let hotkey = Hotkey::install(main)?;
        let tray = Tray::new(main);
        let worker = Worker::start(main);
        eprintln!(
            "[app] ready in {:.1}ms, hotkey via {}",
            t0.elapsed().as_secs_f64() * 1000.0,
            hotkey.describe()
        );
        APP.with(|c| {
            *c.borrow_mut() = Some(App {
                hinst,
                main,
                overlay: Some(overlay),
                _hotkey: hotkey,
                tray: Some(tray),
                result: None,
                next_id: 1,
                pending: None,
                translate_at: None,
                worker,
            })
        });

        // --show：启动完成后立刻弹出遮罩，用来测冷启动
        if std::env::args().any(|a| a == "--show") {
            PostMessageW(Some(main), WM_APP_HOTKEY, WPARAM(0), LPARAM(0))?;
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let handled = with_app(|app| app.pretranslate(&msg)).unwrap_or(false);
            if !handled {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    // 卸载钩子、释放 D3D 资源
    APP.with(|c| c.borrow_mut().take());
    Ok(())
}

/// 显示错误对话框。release 构建没有控制台，启动失败只能这样告诉用户。
pub fn fatal(text: &str) {
    eprintln!("{text}");
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("TransLay"),
            MB_ICONERROR | MB_OK,
        );
    }
}

fn disable_power_throttling() {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        // SAFETY: state 是合法的 PROCESS_POWER_THROTTLING_STATE，大小如实传入。
        if let Err(e) = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        ) {
            eprintln!("[app] disable power throttling failed: {e}");
        }
    }
}

impl App {
    fn on_hotkey(&mut self) {
        // 新的一次截图把上次的译文收掉，迟到的结果也不再复制
        self.close_result();
        // 弹出失败多半是显示设置变了或显卡驱动重置了，重建一次再试；还不行就放弃这次，下次按键再建
        for attempt in 0..2 {
            if self.overlay.is_none() {
                self.rebuild_overlay();
            }
            let Some(o) = &mut self.overlay else { return };
            match o.show() {
                Ok(()) => {
                    self.worker.prepare();
                    return;
                }
                Err(e) => {
                    eprintln!("[app] show failed (attempt {}): {e}", attempt + 1);
                    self.overlay = None;
                }
            }
        }
    }

    /// 遮罩消息：先走原来的框选，再看有没有按 T 产生的翻译请求。
    pub(crate) fn on_overlay(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        let (result, req, started) = {
            let overlay = self.overlay.as_mut()?;
            let result = overlay.handle(hwnd, msg, wparam, lparam);
            let req = overlay.take_request();
            let started = overlay.take_request_at();
            (result, req, started)
        };
        if let Some(req) = req {
            self.begin_translate(req, started.unwrap_or_else(Instant::now));
        }
        result
    }

    fn begin_translate(&mut self, req: TranslateRequest, started: Instant) {
        self.result.take();
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.pending = Some(id);
        self.translate_at = Some((id, started));
        let (work, dpi) = crate::result::monitor_of(req.rect);
        match ResultWindow::open(self.hinst, self.main, req.rect, work, dpi) {
            Ok(win) => self.result = Some(win),
            Err(e) => eprintln!("[app] result window: {e}"),
        }
        self.worker.submit(Job {
            id,
            image: req.image,
            dpi,
        });
    }

    fn on_worker_result(&mut self) {
        for outcome in self.worker.take_results() {
            if self.pending != Some(outcome.id) {
                continue;
            }
            if let Some(win) = &mut self.result {
                win.show_outcome(&outcome);
            }
            if let Some((id, t0)) = self.translate_at
                && id == outcome.id
            {
                eprintln!(
                    "[app] translate shown in {:.0}ms",
                    t0.elapsed().as_secs_f64() * 1000.0
                );
            }
            if let Some(text) = copied_text(&outcome.paragraphs)
                && let Err(e) = crate::clipboard::copy_text(self.main, &text)
            {
                eprintln!("[app] copy translation failed: {e}");
            }
            self.pending = None;
            self.translate_at = None;
        }
    }

    fn close_result(&mut self) {
        self.result.take();
        self.pending = None;
        self.translate_at = None;
    }

    /// 只关 `hwnd` 这个结果窗口。关闭消息是异步的，到的时候可能已经换成新窗口了。
    fn close_result_if(&mut self, hwnd: HWND) {
        if self.result.as_ref().is_some_and(|r| r.hwnd() == hwnd) {
            self.close_result();
        }
    }

    /// 焦点在结果窗口上时，Esc 关闭，Ctrl+A 全选。处理过的消息不再分发。
    fn pretranslate(&mut self, msg: &MSG) -> bool {
        let Some(result) = &self.result else {
            return false;
        };
        if msg.hwnd.0.is_null() {
            return false;
        }
        let root = unsafe { GetAncestor(msg.hwnd, GA_ROOT) };
        if root != result.hwnd() {
            return false;
        }
        if msg.message != WM_KEYDOWN && msg.message != WM_SYSKEYDOWN {
            return false;
        }
        match VIRTUAL_KEY(msg.wParam.0 as u16) {
            VK_ESCAPE => {
                unsafe {
                    let _ = PostMessageW(
                        Some(self.main),
                        WM_APP_CLOSE_RESULT,
                        WPARAM(result.hwnd().0 as usize),
                        LPARAM(0),
                    );
                }
                true
            }
            VK_A if ctrl_down() => {
                result.select_all();
                true
            }
            _ => false,
        }
    }

    /// 显示设置变了（插拔显示器、改分辨率、方向、缩放）。马上释放旧遮罩，
    /// 等设置稳定下来再重建：切换过程中会连续来好几次通知，那时 DXGI 看到的布局也可能还没更新。
    /// 这期间按热键会当场重建，不用等。
    fn on_display_change(&mut self) {
        eprintln!("[app] display changed, rebuild in {REBUILD_DELAY_MS}ms");
        self.overlay = None;
        unsafe {
            SetTimer(Some(self.main), TIMER_REBUILD, REBUILD_DELAY_MS, None);
        }
    }

    fn on_timer(&mut self, id: usize) -> bool {
        if id != TIMER_REBUILD {
            return false;
        }
        if self.overlay.is_none() {
            self.rebuild_overlay();
        }
        true
    }

    /// 截屏和交换链都按当前的显示器重建。先释放旧的，再建新的，
    /// 避免同一块屏幕同时存在两个桌面复制。
    fn rebuild_overlay(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.main), TIMER_REBUILD);
        }
        self.overlay = None;
        let t = Instant::now();
        match Overlay::new(self.hinst) {
            Ok(o) => {
                eprintln!(
                    "[app] overlay rebuilt in {:.1}ms, {} screen(s)",
                    t.elapsed().as_secs_f64() * 1000.0,
                    o.screen_count()
                );
                self.overlay = Some(o);
            }
            Err(e) => eprintln!("[app] rebuild overlay failed: {e}"),
        }
    }

    /// 左键和「截图」走 on_hotkey。右键把主窗口和坐标交回去再弹菜单，
    /// 不然菜单命令进来时还拿着 App 的借用。
    fn on_tray(&mut self, wparam: WPARAM, lparam: LPARAM) -> Option<(HWND, i32, i32)> {
        match self.tray.as_ref()?.on_message(wparam, lparam)? {
            TrayEvent::Capture => {
                self.on_hotkey();
                None
            }
            TrayEvent::Menu(x, y) => Some((self.main, x, y)),
        }
    }

    fn on_command(&mut self, wparam: WPARAM) -> bool {
        match wparam.0 as u16 as u32 {
            ID_CAPTURE => {
                self.on_hotkey();
                true
            }
            ID_EXIT => {
                unsafe { PostQuitMessage(0) };
                true
            }
            _ => false,
        }
    }

    fn on_taskbar_created(&mut self, msg: u32) -> bool {
        if !self
            .tray
            .as_ref()
            .is_some_and(|t| t.is_taskbar_created(msg))
        {
            return false;
        }
        if let Some(tray) = &mut self.tray {
            tray.add();
        }
        true
    }
}

unsafe fn create_main_window(hinst: HINSTANCE) -> Result<HWND> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(main_proc),
            hInstance: hinst,
            lpszClassName: MAIN_CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(Error::from_thread());
        }
        // 普通的隐藏顶层窗口（不用 message-only 窗口），这样才收得到 WM_DISPLAYCHANGE 和 TaskbarCreated 广播
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            MAIN_CLASS,
            w!("TransLay"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        )
    }
}

unsafe extern "system" fn main_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_APP_TRAY {
        let menu_at = with_app(|app| app.on_tray(wparam, lparam)).flatten();
        if let Some((owner, x, y)) = menu_at {
            Tray::popup_menu(owner, x, y);
        }
        return LRESULT(0);
    }
    let handled = match msg {
        WM_HOTKEY | WM_APP_HOTKEY => with_app(|app| app.on_hotkey()),
        WM_APP_RESULT => with_app(|app| app.on_worker_result()),
        WM_APP_CLOSE_RESULT => {
            with_app(|app| app.close_result_if(HWND(wparam.0 as *mut core::ffi::c_void)))
        }
        WM_DISPLAYCHANGE => with_app(|app| app.on_display_change()),
        WM_TIMER => with_app(|app| app.on_timer(wparam.0).then_some(())).flatten(),
        WM_COMMAND => with_app(|app| app.on_command(wparam).then_some(())).flatten(),
        _ => with_app(|app| app.on_taskbar_created(msg).then_some(())).flatten(),
    };
    match handled {
        Some(()) => LRESULT(0),
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn ctrl_down() -> bool {
    unsafe { GetKeyState(i32::from(VK_CONTROL.0)) < 0 }
}

/// 和窗口上半部分一样：每段有译文用译文，没有就用原文（比如中文段落）。没有段落时不改剪贴板。
fn copied_text(paragraphs: &[Paragraph]) -> Option<String> {
    if paragraphs.is_empty() {
        return None;
    }
    let parts: Vec<&str> = paragraphs
        .iter()
        .map(|p| p.target.as_deref().unwrap_or(&p.source))
        .collect();
    Some(parts.join("\r\n\r\n"))
}
