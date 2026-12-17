//! 托盘图标和右键菜单。添加失败只打日志，不让程序退出。

use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, w};

use crate::app::WM_APP_TRAY;

pub const ID_CAPTURE: u32 = 1;
pub const ID_EXIT: u32 = 2;
pub const ID_CLOSE_PINS: u32 = 3;
pub const ID_ONLINE_MT: u32 = 4;

const TIP: &str = "TransLay - Win+Shift+A 截图";
const TRAY_ID: u32 = 1;
/// shellapi.h 里是宏：NIN_KEYSELECT = NIN_SELECT | NINF_KEY。windows 0.62 没有这个常量。
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

pub enum TrayEvent {
    /// 左键或键盘选中图标，效果和热键一样。
    Capture,
    /// 右键。坐标是屏幕像素，菜单要等调用方放开 App 借用后再弹。
    Menu(i32, i32),
}

pub struct Tray {
    hwnd: HWND,
    added: bool,
    taskbar_created: u32,
}

impl Tray {
    pub fn new(hwnd: HWND) -> Self {
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let mut tray = Self {
            hwnd,
            added: false,
            taskbar_created,
        };
        tray.add();
        tray
    }

    pub fn is_taskbar_created(&self, msg: u32) -> bool {
        self.taskbar_created != 0 && msg == self.taskbar_created
    }

    /// 添加图标。Explorer 重启后图标会丢，收到 TaskbarCreated 时再调一次。
    pub fn add(&mut self) {
        let nid = match self.icon_data() {
            Ok(nid) => nid,
            Err(e) => {
                eprintln!("[tray] add icon failed: {e}");
                self.added = false;
                return;
            }
        };
        if let Err(e) = notify(NIM_ADD, &nid) {
            eprintln!("[tray] add icon failed: {e}");
            self.added = false;
            return;
        }
        let mut version = self.identity();
        version.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if let Err(e) = notify(NIM_SETVERSION, &version) {
            eprintln!("[tray] set version failed: {e}");
        }
        self.added = true;
        eprintln!("[tray] icon added");
    }

    pub fn on_message(&self, wparam: WPARAM, lparam: LPARAM) -> Option<TrayEvent> {
        // NOTIFYICON_VERSION_4：lParam 低字是通知码，高字是图标 ID。
        let code = (lparam.0 as u32) & 0xFFFF;
        match code {
            NIN_SELECT | NIN_KEYSELECT => Some(TrayEvent::Capture),
            WM_CONTEXTMENU => {
                let (x, y) = event_point(wparam);
                Some(TrayEvent::Menu(x, y))
            }
            _ => None,
        }
    }

    /// 在鼠标位置弹出菜单。不要在拿着 App 借用的时候调用。
    pub fn popup_menu(hwnd: HWND, x: i32, y: i32, pin_count: usize, online_mt: bool) {
        unsafe {
            let menu = match CreatePopupMenu() {
                Ok(menu) => menu,
                Err(e) => {
                    eprintln!("[tray] create menu failed: {e}");
                    return;
                }
            };
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                ID_CAPTURE as usize,
                w!("截图\tWin+Shift+A"),
            );
            let online_flags = MF_STRING | if online_mt { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(
                menu,
                online_flags,
                ID_ONLINE_MT as usize,
                w!("在线增强翻译（Google）"),
            );
            if pin_count > 0 {
                let label = HSTRING::from(format!("关闭全部贴图 ({pin_count})"));
                let _ = AppendMenuW(menu, MF_STRING, ID_CLOSE_PINS as usize, &label);
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
            let _ = AppendMenuW(menu, MF_STRING, ID_EXIT as usize, w!("退出 TransLay"));
            // 不设成前台窗口的话，点菜单外面菜单不会消失。
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, x, y, None, hwnd, None);
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }

    fn identity(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            ..Default::default()
        }
    }

    fn icon_data(&self) -> windows::core::Result<NOTIFYICONDATAW> {
        let mut nid = self.identity();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = unsafe { LoadIconW(None, IDI_APPLICATION)? };
        write_wide(&mut nid.szTip, TIP);
        Ok(nid)
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if !self.added {
            return;
        }
        self.added = false;
        let nid = self.identity();
        if let Err(e) = notify(NIM_DELETE, &nid) {
            eprintln!("[tray] remove icon failed: {e}");
        }
        eprintln!("[tray] icon removed");
    }
}

fn notify(msg: NOTIFY_ICON_MESSAGE, nid: &NOTIFYICONDATAW) -> windows::core::Result<()> {
    unsafe {
        if Shell_NotifyIconW(msg, nid).as_bool() {
            Ok(())
        } else {
            Err(Error::from_thread())
        }
    }
}

fn write_wide(dst: &mut [u16], text: &str) {
    let mut n = 0;
    for unit in text.encode_utf16() {
        if n + 1 >= dst.len() {
            break;
        }
        dst[n] = unit;
        n += 1;
    }
    if n < dst.len() {
        dst[n] = 0;
    }
}

/// NOTIFYICON_VERSION_4 把点击坐标塞在 wParam 里：低字 x，高字 y，有符号。
/// 键盘弹出时坐标是 -1,-1，改用当前光标位置。
fn event_point(wparam: WPARAM) -> (i32, i32) {
    let x = wparam.0 as u16 as i16 as i32;
    let y = (wparam.0 >> 16) as u16 as i16 as i32;
    if x == -1 && y == -1 {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        (pt.x, pt.y)
    } else {
        (x, y)
    }
}
