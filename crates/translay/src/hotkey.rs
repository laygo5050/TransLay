//! 全局快捷键 Win+Shift+A。
//!
//! 先试 `RegisterHotKey`。这个组合被系统预留，通常会失败（错误 1409），失败了再改用低级键盘钩子
//! （`WH_KEYBOARD_LL`）截获它。钩子装在单独的线程上，回调里只给主窗口发消息就返回：
//! 回调慢了会拖慢全系统的键盘输入，超时太多次系统还会悄悄移除钩子。
//! 遮罩深度休眠时，钩子还会在 Win+Shift 按下的那一刻提前通知主窗口重建（`arm_prewarm`）。

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HRESULT, Result};

use crate::app::{WM_APP_HOTKEY, WM_APP_PREWARM};

const HOTKEY_ID: i32 = 1;
const VK_A: u32 = 0x41;
/// 未分配的虚拟键。吞掉 A 之后补发一次它，松开 Win 时系统就不会当成"单按了 Win"去弹开始菜单。
const VK_NOOP: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

/// 钩子回调要通知的主窗口。
static TARGET: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// 已经截获了 A 的按下，接下来 A 的自动重复和松开也要吞掉。
static SWALLOWING: AtomicBool = AtomicBool::new(false);
/// 计时零点，和下面的按键时刻配合，用来在日志里算"按键 → 主线程开始处理"的延迟。
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// 最近一次截获热键的时刻：EPOCH 之后的纳秒数 + 1，0 表示没有待处理的按键。
static PRESSED_AT: AtomicU64 = AtomicU64::new(0);
/// 遮罩在深度休眠时为 true：一看到 Win+Shift 按下（还没按 A）就通知主窗口提前重建，
/// 把重建的耗时藏进按 A 之前的那段时间。通知一次就清掉，主窗口再次休眠时重新打开。
static PREWARM: AtomicBool = AtomicBool::new(false);

pub enum Hotkey {
    Registered(HWND),
    Hook {
        thread_id: u32,
        thread: Option<JoinHandle<()>>,
    },
}

impl Hotkey {
    /// 安装热键，按下时给 `target` 发 `WM_HOTKEY`（RegisterHotKey）或 `WM_APP_HOTKEY`（钩子）。
    pub fn install(target: HWND) -> Result<Hotkey> {
        unsafe {
            if RegisterHotKey(
                Some(target),
                HOTKEY_ID,
                MOD_WIN | MOD_SHIFT | MOD_NOREPEAT,
                VK_A,
            )
            .is_ok()
            {
                return Ok(Hotkey::Registered(target));
            }
        }
        TARGET.store(target.0, Ordering::Release);
        EPOCH.get_or_init(Instant::now);
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("hotkey-hook".into())
            .spawn(move || hook_thread(tx))
            .map_err(|_| windows::core::Error::from(E_FAIL))?;
        match rx.recv() {
            Ok(Ok(thread_id)) => Ok(Hotkey::Hook {
                thread_id,
                thread: Some(thread),
            }),
            Ok(Err(code)) => {
                let _ = thread.join();
                Err(code.into())
            }
            Err(_) => Err(E_FAIL.into()),
        }
    }

    pub fn describe(&self) -> &'static str {
        match self {
            Hotkey::Registered(_) => "RegisterHotKey",
            Hotkey::Hook { .. } => "low-level keyboard hook",
        }
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        match self {
            Hotkey::Registered(hwnd) => unsafe {
                let _ = UnregisterHotKey(Some(*hwnd), HOTKEY_ID);
            },
            Hotkey::Hook { thread_id, thread } => {
                unsafe {
                    let _ = PostThreadMessageW(*thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                if let Some(t) = thread.take() {
                    let _ = t.join();
                }
            }
        }
    }
}

fn hook_thread(tx: mpsc::Sender<std::result::Result<u32, HRESULT>>) {
    unsafe {
        // 钩子回调在这个线程上执行。提高优先级，系统繁忙时按键也能及时放行
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let hinst = GetModuleHandleW(None).ok().map(HINSTANCE::from);
        let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hinst, 0) {
            Ok(h) => h,
            Err(e) => {
                let _ = tx.send(Err(e.code()));
                return;
            }
        };
        // 先建好线程消息队列，Drop 里 PostThreadMessageW(WM_QUIT) 才不会丢
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        let _ = tx.send(Ok(GetCurrentThreadId()));
        // 低级钩子要求装钩子的线程有消息循环。这个线程没有窗口，收到 WM_QUIT 就退出
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
        let _ = UnhookWindowsHookEx(hook);
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if down
            && PREWARM.load(Ordering::Relaxed)
            && combo_pressing(k.vkCode)
            && PREWARM.swap(false, Ordering::Relaxed)
        {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(TARGET.load(Ordering::Acquire))),
                    WM_APP_PREWARM,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        // 注入的按键（SendInput）也处理，自动化测试靠它；自己补发的 VK_NOOP 不是 A，不会进来
        if k.vkCode == VK_A {
            if down && SWALLOWING.load(Ordering::Relaxed) {
                return LRESULT(1); // 按住不放时的自动重复，不再触发
            }
            if down && combo_held() {
                SWALLOWING.store(true, Ordering::Relaxed);
                if let Some(epoch) = EPOCH.get() {
                    PRESSED_AT.store(epoch.elapsed().as_nanos() as u64 + 1, Ordering::Relaxed);
                }
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(TARGET.load(Ordering::Acquire))),
                        WM_APP_HOTKEY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                    send_noop_key();
                }
                return LRESULT(1);
            }
            if !down && SWALLOWING.swap(false, Ordering::Relaxed) {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000 != 0 }
}

/// Win 和 Shift 按着，Ctrl 和 Alt 没按。
fn combo_held() -> bool {
    (key_down(VK_LWIN) || key_down(VK_RWIN))
        && key_down(VK_SHIFT)
        && !key_down(VK_CONTROL)
        && !key_down(VK_MENU)
}

/// 正在按下的键 `vk` 让 Win 和 Shift 都处于按住状态（Ctrl、Alt 没按）。
/// 钩子回调里 GetAsyncKeyState 还没反映这次按下，所以 `vk` 本身要单独算。
fn combo_pressing(vk: u32) -> bool {
    let is = |v: VIRTUAL_KEY| vk == u32::from(v.0);
    let win = is(VK_LWIN) || is(VK_RWIN);
    let shift = is(VK_LSHIFT) || is(VK_RSHIFT) || is(VK_SHIFT);
    (win || shift)
        && (win || key_down(VK_LWIN) || key_down(VK_RWIN))
        && (shift || key_down(VK_SHIFT))
        && !key_down(VK_CONTROL)
        && !key_down(VK_MENU)
}

/// 打开或关闭"按下 Win+Shift 就提前重建遮罩"。只在钩子方式下有效。
pub fn arm_prewarm(on: bool) {
    PREWARM.store(on, Ordering::Relaxed);
}

/// 取走最近一次热键按下到现在的毫秒数（只有钩子方式有）。取过一次就清零。
pub fn take_press_age_ms() -> Option<f64> {
    let at = PRESSED_AT.swap(0, Ordering::Relaxed);
    let epoch = EPOCH.get()?;
    (at != 0).then(|| (epoch.elapsed().as_nanos() as u64).saturating_sub(at - 1) as f64 / 1e6)
}

/// 发送一次未分配虚拟键的按下和松开。除了防开始菜单，遮罩抢前台时也用它（见 overlay::take_focus）。
pub fn send_noop_key() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_NOOP,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}
