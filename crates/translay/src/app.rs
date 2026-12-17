//! 程序主体：隐藏的主窗口接收热键和系统通知，所有窗口的消息循环都在主线程。

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation,
};
use windows::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, Owned, PCWSTR, PWSTR, Result, w};

use crate::capture::Image;
use crate::hotkey::Hotkey;
use crate::overlay::{Overlay, TranslateRequest};
use crate::pin::{PinAction, PinManager};
use crate::toolbar::ToolbarCmd;
use crate::tray::{ID_CAPTURE, ID_CLOSE_PINS, ID_EXIT, ID_ONLINE_MT, Tray, TrayEvent};
use crate::worker::{Job, Worker};

/// 低级键盘钩子线程发给主窗口的"热键按下"消息。
pub const WM_APP_HOTKEY: u32 = WM_APP + 1;
/// 托盘图标的回调消息。
pub const WM_APP_TRAY: u32 = WM_APP + 2;
/// 工作线程识别翻译完成，结果在 channel 里，消息本身不带数据。
pub const WM_APP_RESULT: u32 = WM_APP + 3;
/// 遮罩收起后弹保存对话框。图像在 pending_save 里，消息本身不带数据。
/// 对话框会泵消息，必须在 with_app 外面处理。
pub const WM_APP_SAVE: u32 = WM_APP + 4;
/// 遮罩显示后在下一条消息读回当前屏幕，交给后台线程提前检测文字。
pub const WM_APP_PRECOMPUTE: u32 = WM_APP + 5;
/// 遮罩休眠时，钩子线程看到 Win+Shift 按下就发这条，主窗口提前重建遮罩。
pub const WM_APP_PREWARM: u32 = WM_APP + 6;
/// 工作线程因为空闲释放了模型。遮罩也在休眠的话，把工作集交还给系统。
pub const WM_APP_MODELS_RELEASED: u32 = WM_APP + 7;

const MAIN_CLASS: windows::core::PCWSTR = w!("TransLay.Main");

/// 显示设置变化后延迟重建遮罩用的定时器。
const TIMER_REBUILD: usize = 1;
/// 最后一次显示设置变化通知之后等这么久再重建。
const REBUILD_DELAY_MS: u32 = 1000;
/// 遮罩收起后开始计时，到点进入深度休眠。
const TIMER_SLEEP: usize = 2;
/// 深度休眠：遮罩收起这么久没再用，就把整个遮罩（D3D 设备、桌面复制、每块屏幕的交换链和截屏纹理、
/// 按钮栏和画布窗口）释放掉，只留钩子、托盘和贴图。常驻时这些要占几百 MB（显卡驱动的缓冲 + 每块屏幕
/// 4 张整屏纹理），休眠后进程只剩十几 MB。代价是下一次弹出要先重建；按下 Win+Shift 时就开始重建，
/// 大部分耗时能藏在按 A 之前。连续截图时一直不休眠，弹出速度不受影响。
const SLEEP_AFTER_MS: u32 = 60_000;

pub struct App {
    hinst: HINSTANCE,
    pub main: HWND,
    /// 显示器变化后重建失败时为 None，下次按热键再试。
    pub overlay: Option<Overlay>,
    _hotkey: Hotkey,
    tray: Option<Tray>,
    next_id: u64,
    /// 从按下翻译到译文显示出来的计时。
    translate_at: Option<(u64, Instant)>,
    /// 等保存对话框取走的图。hide 不会清它。
    pending_save: Option<Image>,
    pins: PinManager,
    precompute_session: u64,
    precompute_active: bool,
    online_mt: bool,
    worker: Worker,
    /// 遮罩因为闲置被释放了（深度休眠）。和重建失败导致的 overlay 为 None 区分开。
    asleep: bool,
    /// 休眠定时器正在计时。
    sleep_armed: bool,
    /// 收起多久后休眠。默认 SLEEP_AFTER_MS；测速时用环境变量 TRANSLAY_SLEEP_MS 改短。
    sleep_after_ms: u32,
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
        let pins = PinManager::new(hinst, overlay.gfx())?;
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
                next_id: 1,
                translate_at: None,
                pending_save: None,
                pins,
                precompute_session: 0,
                precompute_active: false,
                online_mt: true,
                worker,
                asleep: false,
                sleep_armed: false,
                sleep_after_ms: std::env::var("TRANSLAY_SLEEP_MS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(SLEEP_AFTER_MS),
            })
        });
        // 启动时建好的遮罩如果一直没用，到点也休眠
        with_app(|app| app.update_sleep_timer());
        crate::mem::log("ready");

        // --show：启动完成后立刻弹出遮罩，用来测冷启动
        if std::env::args().any(|a| a == "--show") {
            PostMessageW(Some(main), WM_APP_HOTKEY, WPARAM(0), LPARAM(0))?;
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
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
        // 弹出失败多半是显示设置变了或显卡驱动重置了，重建一次再试；还不行就放弃这次，下次按键再建
        for attempt in 0..2 {
            if self.overlay.is_none() {
                self.rebuild_overlay();
            }
            let Some(o) = &mut self.overlay else { return };
            match o.show() {
                Ok(()) => {
                    self.update_sleep_timer();
                    self.precompute_session = self.precompute_session.wrapping_add(1);
                    self.precompute_active = false;
                    self.worker.prepare();
                    unsafe {
                        let _ = PostMessageW(
                            Some(self.main),
                            WM_APP_PRECOMPUTE,
                            WPARAM(self.precompute_session as usize),
                            LPARAM(0),
                        );
                    }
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
        let result = self.overlay.as_mut()?.handle(hwnd, msg, wparam, lparam);
        self.begin_requested_translate();
        self.sync_precompute();
        self.flush_save();
        self.flush_pin();
        result
    }

    /// 按钮栏点击。翻译、复制、保存、关闭都在遮罩里做完。
    pub(crate) fn on_toolbar(&mut self, cmd: ToolbarCmd) {
        eprintln!("[toolbar] {cmd:?}");
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.command(cmd);
        }
        self.begin_requested_translate();
        self.sync_precompute();
        self.flush_save();
        self.flush_pin();
    }

    pub(crate) fn on_board_copy(&mut self) {
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.on_board_copy();
        }
        self.sync_precompute();
        self.flush_save();
    }

    pub(crate) fn on_board_double_click(&mut self, hwnd: HWND) {
        let copy = self
            .overlay
            .as_ref()
            .is_some_and(|overlay| overlay.board_plain_double_click(hwnd));
        if copy {
            self.on_board_copy();
        }
    }

    pub(crate) fn on_board_msg(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> bool {
        self.overlay
            .as_mut()
            .is_some_and(|overlay| overlay.on_board_msg(hwnd, msg, wparam, lparam))
    }

    pub(crate) fn paint_board(&mut self, hwnd: HWND) -> bool {
        self.overlay
            .as_mut()
            .is_some_and(|overlay| overlay.paint_board(hwnd))
    }

    /// 取走遮罩里刚产生的翻译请求并开始翻译。按 T 和点「翻译」共用。
    fn begin_requested_translate(&mut self) {
        let (req, started) = {
            let Some(overlay) = self.overlay.as_mut() else {
                return;
            };
            (overlay.take_request(), overlay.take_request_at())
        };
        if let Some(req) = req {
            self.begin_translate(req, started.unwrap_or_else(Instant::now));
        }
    }

    fn begin_translate(&mut self, req: TranslateRequest, started: Instant) {
        eprintln!(
            "[app] translate {}x{} at {} dpi",
            req.rect.right - req.rect.left,
            req.rect.bottom - req.rect.top,
            req.dpi
        );
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.translate_at = Some((id, started));
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.set_pending(id);
        }
        self.worker.submit(Job {
            id,
            rect: req.rect,
            image: req.image,
            dpi: req.dpi,
            online_mt: self.online_mt,
        });
    }

    fn on_precompute(&mut self, session: u64) {
        if session != self.precompute_session {
            return;
        }
        let Some((screen_rect, dpi, image)) = self
            .overlay
            .as_ref()
            .filter(|o| o.is_visible())
            .and_then(|o| o.read_active_screen())
        else {
            return;
        };
        self.precompute_active = true;
        self.worker
            .precompute_start(session, screen_rect, dpi, image);
    }

    fn sync_precompute(&mut self) {
        // 每次遮罩相关的消息处理完都会走到这里，顺便看遮罩是不是刚收起
        self.update_sleep_timer();
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        if !overlay.is_visible() {
            if self.precompute_active {
                self.precompute_active = false;
                self.worker.cancel_precompute();
            }
            return;
        }
        if let Some(rect) = overlay.take_precompute_hint() {
            self.worker.precompute_hint(self.precompute_session, rect);
        }
    }

    /// 遮罩建好但收着时开始休眠倒计时，显示出来就停。已经在计时就不重置，从收起那一刻算起。
    fn update_sleep_timer(&mut self) {
        let idle = self.overlay.as_ref().is_some_and(|o| !o.is_visible());
        if idle == self.sleep_armed {
            return;
        }
        unsafe {
            if idle {
                SetTimer(Some(self.main), TIMER_SLEEP, self.sleep_after_ms, None);
            } else {
                let _ = KillTimer(Some(self.main), TIMER_SLEEP);
            }
        }
        self.sleep_armed = idle;
    }

    /// 深度休眠：释放整个遮罩，见 SLEEP_AFTER_MS。
    fn sleep(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.main), TIMER_SLEEP);
        }
        self.sleep_armed = false;
        // 计时期间又弹出了（定时器消息已经排在队列里）或者遮罩已经没了，都不用休眠
        if self.overlay.as_ref().is_none_or(|o| o.is_visible()) {
            return;
        }
        if self.precompute_active {
            self.precompute_active = false;
            self.worker.cancel_precompute();
        }
        self.overlay = None;
        self.asleep = true;
        crate::hotkey::arm_prewarm(true);
        crate::mem::compact_heap();
        crate::mem::log("overlay asleep");
        self.trim_if_idle();
    }

    /// 遮罩休眠且模型都已释放：进程彻底闲下来了，把工作集交还给系统，见 `mem::trim_working_set`。
    /// 两件事谁后发生，谁来调这里。
    fn trim_if_idle(&mut self) {
        if self.asleep && self.overlay.is_none() && !crate::worker::models_loaded() {
            crate::mem::trim_working_set();
            crate::mem::log("working set trimmed");
        }
    }

    /// 休眠中按下了 Win+Shift：多半马上要按 A，先把遮罩建起来。
    fn on_prewarm(&mut self) {
        if self.asleep && self.overlay.is_none() {
            eprintln!("[app] prewarm on Win+Shift");
            self.rebuild_overlay();
        }
    }

    fn on_worker_result(&mut self) {
        for outcome in self.worker.take_results() {
            let id = outcome.id;
            let shown = outcome.image.is_some();
            let is_upgrade = outcome.is_upgrade;
            let handled = self
                .overlay
                .as_mut()
                .is_some_and(|overlay| overlay.on_outcome(outcome));
            if handled
                && shown
                && !is_upgrade
                && let Some((pending, t0)) = self.translate_at
                && pending == id
            {
                eprintln!(
                    "[app] translate shown in {:.0}ms",
                    t0.elapsed().as_secs_f64() * 1000.0
                );
                self.translate_at = None;
            }
        }
    }

    /// 遮罩把图放进待保存槽之后，通知主窗口去弹对话框。
    fn flush_save(&mut self) {
        let Some(image) = self
            .overlay
            .as_mut()
            .and_then(|overlay| overlay.take_save())
        else {
            return;
        };
        self.pending_save = Some(image);
        unsafe {
            let _ = PostMessageW(Some(self.main), WM_APP_SAVE, WPARAM(0), LPARAM(0));
        }
    }

    /// 遮罩把图放进待钉住槽之后，打开置顶贴图窗口。
    fn flush_pin(&mut self) {
        let Some((rect, image)) = self.overlay.as_mut().and_then(|o| o.take_pin()) else {
            return;
        };
        self.pins.add(rect, image);
    }

    pub(crate) fn on_pin_mouse(&mut self, hwnd: HWND, msg: u32, lparam: LPARAM) {
        self.pins.on_mouse(hwnd, msg, lparam);
    }

    pub(crate) fn on_pin_wheel(&mut self, hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
        self.pins.on_wheel(hwnd, wparam, lparam);
    }

    pub(crate) fn close_pin(&mut self, hwnd: HWND) {
        self.pins.close(hwnd);
    }

    pub(crate) fn paint_pin(&mut self, hwnd: HWND) -> bool {
        self.pins.paint(hwnd)
    }

    pub(crate) fn pin_menu_count(&self, hwnd: HWND) -> Option<usize> {
        self.pins.contains(hwnd).then(|| self.pins.count())
    }

    pub(crate) fn on_pin_command(&mut self, hwnd: HWND, wparam: WPARAM) {
        if let Some(PinAction::Save(image)) = self.pins.command(hwnd, wparam) {
            self.pending_save = Some(image);
            unsafe {
                let _ = PostMessageW(Some(self.main), WM_APP_SAVE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// 显示设置变了（插拔显示器、改分辨率、方向、缩放）。马上释放旧遮罩，
    /// 等设置稳定下来再重建：切换过程中会连续来好几次通知，那时 DXGI 看到的布局也可能还没更新。
    /// 这期间按热键会当场重建，不用等。
    fn on_display_change(&mut self) {
        // 休眠时没有遮罩要扔，也不用重建：下次弹出时本来就按当时的显示器新建
        if self.asleep {
            eprintln!("[app] display changed while asleep");
            return;
        }
        eprintln!("[app] display changed, rebuild in {REBUILD_DELAY_MS}ms");
        if self.precompute_active {
            self.precompute_active = false;
            self.worker.cancel_precompute();
        }
        self.overlay = None;
        unsafe {
            let _ = KillTimer(Some(self.main), TIMER_SLEEP);
            SetTimer(Some(self.main), TIMER_REBUILD, REBUILD_DELAY_MS, None);
        }
        self.sleep_armed = false;
    }

    fn on_timer(&mut self, id: usize) -> bool {
        match id {
            TIMER_REBUILD => {
                if self.overlay.is_none() && !self.asleep {
                    self.rebuild_overlay();
                }
                true
            }
            TIMER_SLEEP => {
                self.sleep();
                true
            }
            _ => false,
        }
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
                self.asleep = false;
                crate::hotkey::arm_prewarm(false);
                self.update_sleep_timer();
            }
            Err(e) => eprintln!("[app] rebuild overlay failed: {e}"),
        }
    }

    /// 左键和「截图」走 on_hotkey。右键把主窗口和坐标交回去再弹菜单，
    /// 不然菜单命令进来时还拿着 App 的借用。
    fn on_tray(&mut self, wparam: WPARAM, lparam: LPARAM) -> Option<(HWND, i32, i32, usize, bool)> {
        match self.tray.as_ref()?.on_message(wparam, lparam)? {
            TrayEvent::Capture => {
                self.on_hotkey();
                None
            }
            TrayEvent::Menu(x, y) => Some((self.main, x, y, self.pins.count(), self.online_mt)),
        }
    }

    fn on_command(&mut self, wparam: WPARAM) -> bool {
        match wparam.0 as u16 as u32 {
            ID_CAPTURE => {
                self.on_hotkey();
                true
            }
            ID_ONLINE_MT => {
                self.online_mt = !self.online_mt;
                eprintln!("[app] online_mt={}", self.online_mt);
                true
            }
            ID_CLOSE_PINS => {
                self.pins.close_all();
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
    // 保存对话框自己会泵消息，不能在拿着 App 借用的时候弹。
    if msg == WM_APP_SAVE {
        let image = with_app(|app| app.pending_save.take()).flatten();
        if let Some(image) = image
            && let Err(e) = save_png_dialog(hwnd, &image)
        {
            unsafe {
                let _ = MessageBoxW(
                    Some(hwnd),
                    &HSTRING::from(format!("保存失败：{e}")),
                    w!("TransLay"),
                    MB_ICONERROR | MB_OK,
                );
            }
        }
        return LRESULT(0);
    }
    if msg == WM_APP_TRAY {
        let menu_at = with_app(|app| app.on_tray(wparam, lparam)).flatten();
        if let Some((owner, x, y, pin_count, online_mt)) = menu_at {
            Tray::popup_menu(owner, x, y, pin_count, online_mt);
        }
        return LRESULT(0);
    }
    let handled = match msg {
        WM_HOTKEY | WM_APP_HOTKEY => with_app(|app| app.on_hotkey()),
        WM_APP_RESULT => with_app(|app| app.on_worker_result()),
        WM_APP_PRECOMPUTE => with_app(|app| app.on_precompute(wparam.0 as u64)),
        WM_APP_PREWARM => with_app(|app| app.on_prewarm()),
        WM_APP_MODELS_RELEASED => with_app(|app| app.trim_if_idle()),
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

/// 弹出保存对话框，把图写成 PNG。用户取消不是错误。
fn save_png_dialog(owner: HWND, image: &Image) -> std::result::Result<(), String> {
    let now = unsafe { GetLocalTime() };
    let name = format!(
        "TransLay_{:04}{:02}{:02}_{:02}{:02}{:02}.png",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    );
    let mut file = vec![0u16; 32_768];
    let encoded: Vec<u16> = name.encode_utf16().collect();
    file[..encoded.len()].copy_from_slice(&encoded);
    // 滤镜字符串中间和末尾都要有 \0。
    let filter: Vec<u16> = "PNG\0*.png\0\0".encode_utf16().collect();
    let initial = pictures_dir().unwrap_or_default();
    let mut initial_wide: Vec<u16> = initial.encode_utf16().chain(std::iter::once(0)).collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrInitialDir: PCWSTR(initial_wide.as_mut_ptr()),
        lpstrDefExt: w!("png"),
        nFilterIndex: 1,
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    let picked = unsafe { GetSaveFileNameW(&mut ofn).as_bool() };
    if !picked {
        let err = unsafe { CommDlgExtendedError() };
        if err.0 == 0 {
            return Ok(());
        }
        return Err(format!("对话框错误 {}", err.0));
    }
    let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    let path = String::from_utf16(&file[..end]).map_err(|e| e.to_string())?;
    write_png(&path, image)
}

fn pictures_dir() -> Option<String> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.as_ptr().cast()));
        text
    }
}

fn write_png(path: &str, image: &Image) -> std::result::Result<(), String> {
    let expect = image.width as usize * image.height as usize * 4;
    if image.data.len() < expect {
        return Err(format!(
            "图像数据 {} 字节，{}x{} 需要 {expect}",
            image.data.len(),
            image.width,
            image.height
        ));
    }
    let mut rgba = image.data[..expect].to_vec();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), image.width, image.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .map_err(|e| e.to_string())?
        .write_image_data(&rgba)
        .map_err(|e| e.to_string())
}
