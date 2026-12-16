//! 选区旁边的译文窗口：只读文本框，可以选中一部分复制。

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{EM_SETMARGINS, EM_SETSEL};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

use crate::app::WM_APP_CLOSE_RESULT;
use crate::worker::{Outcome, Paragraph};

const CLASS: PCWSTR = w!("TransLay.Result");
/// 只读 EDIT 的左右边距位。EM_SETMARGINS 用它们表示要改哪一侧。
const EC_LEFTMARGIN: usize = 1;
const EC_RIGHTMARGIN: usize = 2;

struct ResultState {
    font: HFONT,
    edit: HWND,
    pad: i32,
    main: HWND,
    /// 主窗口正在销毁它，失去激活时不要再发关闭消息。
    closing: bool,
}

pub struct ResultWindow {
    hwnd: HWND,
    edit: HWND,
    font: HFONT,
    sel: RECT,
    work: RECT,
    dpi: u32,
}

impl ResultWindow {
    pub(crate) fn open(
        hinst: HINSTANCE,
        main: HWND,
        sel: RECT,
        work: RECT,
        dpi: u32,
    ) -> Result<Self> {
        unsafe { register_class(hinst)? };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("TransLay"),
                WS_POPUP | WS_BORDER,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst),
                None,
            )?
        };
        let win = unsafe { finish(hwnd, main, sel, work, dpi) };
        if win.is_err() {
            destroy_hwnd(hwnd);
        }
        win
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub(crate) fn show_outcome(&mut self, outcome: &Outcome) {
        let text = body_text(false, outcome.notice.as_deref(), &outcome.paragraphs);
        self.set_text(&text);
    }

    pub(crate) fn select_all(&self) {
        unsafe {
            let _ = SendMessageW(self.edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }

    fn set_text(&mut self, text: &str) {
        unsafe {
            let _ = SetWindowTextW(self.edit, &HSTRING::from(text));
        }
        self.relayout(text);
    }

    fn relayout(&self, text: &str) {
        let (w, h) = window_size(self.hwnd, self.font, text, self.sel, self.work, self.dpi);
        let (x, y) = place(self.sel, self.work, (w, h), dip_px(8, self.dpi));
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        }
    }
}

impl Drop for ResultWindow {
    fn drop(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }
        destroy_hwnd(self.hwnd);
        self.hwnd = HWND(std::ptr::null_mut());
    }
}

unsafe fn finish(hwnd: HWND, main: HWND, sel: RECT, work: RECT, dpi: u32) -> Result<ResultWindow> {
    unsafe {
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            edit_style(),
            0,
            0,
            0,
            0,
            Some(hwnd),
            None,
            None,
            None,
        )?;
        let font = create_font(dpi)?;
        let _ = SendMessageW(
            edit,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        // 去掉默认左右边距，换行位置才和 DrawTextW 量出来的一致
        let _ = SendMessageW(
            edit,
            EM_SETMARGINS,
            Some(WPARAM(EC_LEFTMARGIN | EC_RIGHTMARGIN)),
            Some(LPARAM(0)),
        );
        let state = Box::new(ResultState {
            font,
            edit,
            pad: dip_px(8, dpi),
            main,
            closing: false,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        let mut win = ResultWindow {
            hwnd,
            edit,
            font,
            sel,
            work,
            dpi,
        };
        win.set_text(&body_text(true, None, &[]));
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        let how = crate::overlay::take_focus(hwnd);
        let _ = SetFocus(Some(edit));
        eprintln!("[result] shown, focus {how}");
        Ok(win)
    }
}

fn edit_style() -> WINDOW_STYLE {
    WINDOW_STYLE(
        (WS_CHILD | WS_VISIBLE | WS_VSCROLL).0
            | ES_MULTILINE as u32
            | ES_READONLY as u32
            | ES_AUTOVSCROLL as u32,
    )
}

fn create_font(dpi: u32) -> Result<HFONT> {
    let mut lf = LOGFONTW {
        lfHeight: point_height(10, dpi),
        lfWeight: FW_NORMAL.0 as i32,
        lfCharSet: DEFAULT_CHARSET,
        lfOutPrecision: OUT_DEFAULT_PRECIS,
        lfClipPrecision: CLIP_DEFAULT_PRECIS,
        lfQuality: CLEARTYPE_QUALITY,
        lfPitchAndFamily: DEFAULT_PITCH.0 | FF_DONTCARE.0,
        ..Default::default()
    };
    let name = "Microsoft YaHei UI";
    for (i, unit) in name.encode_utf16().enumerate() {
        if i + 1 >= lf.lfFaceName.len() {
            break;
        }
        lf.lfFaceName[i] = unit;
    }
    let font = unsafe { CreateFontIndirectW(&lf) };
    if font.0.is_null() {
        Err(Error::from_thread())
    } else {
        Ok(font)
    }
}

fn destroy_hwnd(hwnd: HWND) {
    unsafe {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ResultState;
        if !p.is_null() {
            (*p).closing = true;
        }
        let _ = DestroyWindow(hwnd);
    }
}

unsafe fn register_class(hinst: HINSTANCE) -> Result<()> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(result_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            let e = Error::from_thread();
            if e.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(e);
            }
        }
        Ok(())
    }
}

unsafe extern "system" fn result_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_SIZE => {
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ResultState;
                if !p.is_null() {
                    let edit = (*p).edit;
                    let pad = (*p).pad;
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let w = (rc.right - pad * 2).max(0);
                    let h = (rc.bottom - pad * 2).max(0);
                    let _ = MoveWindow(edit, pad, pad, w, h, true);
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == WA_INACTIVE as usize {
                    ask_close(hwnd);
                }
                LRESULT(0)
            }
            // Alt+F4 会走到 WM_CLOSE。这里只通知主窗口，不自己 DestroyWindow。
            WM_CLOSE => {
                ask_close(hwnd);
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC => {
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                let _ = SetTextColor(hdc, COLORREF(0));
                let _ = SetBkColor(hdc, COLORREF(0x00FF_FFFF));
                let _ = SetBkMode(hdc, OPAQUE);
                LRESULT(GetStockObject(WHITE_BRUSH).0 as isize)
            }
            WM_DESTROY => {
                let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut ResultState;
                if !raw.is_null() {
                    let state = Box::from_raw(raw);
                    let _ = DeleteObject(HGDIOBJ::from(state.font));
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 请主窗口关掉这个窗口。wParam 带上窗口句柄：消息晚到时窗口可能已经换成新的，主窗口对得上才关。
fn ask_close(hwnd: HWND) {
    unsafe {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ResultState;
        if p.is_null() || (*p).closing {
            return;
        }
        let main = (*p).main;
        let _ = PostMessageW(
            Some(main),
            WM_APP_CLOSE_RESULT,
            WPARAM(hwnd.0 as usize),
            LPARAM(0),
        );
    }
}

/// 选区所在显示器的工作区和 DPI。失败时退回 1920×1080、96 DPI。
pub(crate) fn monitor_of(sel: RECT) -> (RECT, u32) {
    unsafe {
        let monitor = MonitorFromRect(&sel, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        let work = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let mut dpi_x = 0u32;
        let mut dpi_y = 0u32;
        let dpi = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x != 0
        {
            dpi_x
        } else {
            eprintln!("[result] GetDpiForMonitor failed, use 96");
            96
        };
        (work, dpi)
    }
}

fn body_text(loading: bool, notice: Option<&str>, paragraphs: &[Paragraph]) -> String {
    if loading {
        return "正在识别和翻译…".to_string();
    }
    // 各块之间空一行
    let mut blocks: Vec<&str> = Vec::new();
    blocks.extend(notice);
    blocks.extend(
        paragraphs
            .iter()
            .map(|p| p.target.as_deref().unwrap_or(&p.source)),
    );
    if paragraphs.iter().any(|p| p.target.is_some()) {
        blocks.push("—— 原文 ——");
        blocks.extend(paragraphs.iter().map(|p| p.source.as_str()));
    }
    normalize_newlines(&blocks.join("\r\n\r\n"))
}

fn normalize_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                out.push('\r');
                out.push('\n');
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' => {
                out.push('\r');
                out.push('\n');
            }
            other => out.push(other),
        }
    }
    out
}

fn window_size(hwnd: HWND, font: HFONT, text: &str, sel: RECT, work: RECT, dpi: u32) -> (i32, i32) {
    let sel_w = (sel.right - sel.left).max(1);
    let outer_w = dip_px(px_dip(sel_w, dpi).clamp(360, 720), dpi).max(1);
    let (frame_w, frame_h) = frame_insets();
    let pad = dip_px(8, dpi);
    let text_w = (outer_w - frame_w - pad * 2).max(1);
    let text_h = measure_text(hwnd, font, text, text_w);
    let min_h = dip_px(80, dpi);
    let work_h = (work.bottom - work.top).max(0);
    let max_h = ((i64::from(work_h) * 60 + 50) / 100) as i32;
    let client_h = (text_h + pad * 2).clamp(min_h, max_h.max(min_h));
    (outer_w, client_h + frame_h)
}

fn measure_text(hwnd: HWND, font: HFONT, text: &str, width: i32) -> i32 {
    if text.is_empty() || width <= 0 {
        return 0;
    }
    unsafe {
        let hdc = GetDC(Some(hwnd));
        if hdc.0.is_null() {
            return 0;
        }
        let old = SelectObject(hdc, HGDIOBJ::from(font));
        let mut utf16: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: 0,
        };
        let height = DrawTextW(
            hdc,
            &mut utf16,
            &mut rc,
            DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
        );
        if !old.0.is_null() {
            SelectObject(hdc, old);
        }
        let _ = ReleaseDC(Some(hwnd), hdc);
        height.max(0)
    }
}

fn frame_insets() -> (i32, i32) {
    let mut rc = RECT::default();
    let ok = unsafe {
        AdjustWindowRectEx(
            &mut rc,
            WS_POPUP | WS_BORDER,
            false,
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        )
        .is_ok()
    };
    if !ok {
        return (0, 0);
    }
    (rc.right - rc.left, rc.bottom - rc.top)
}

/// sel：选区；work：选区所在显示器的工作区；size：窗口大小；gap：间距。返回窗口左上角。
/// 坐标都是物理像素。
fn place(sel: RECT, work: RECT, size: (i32, i32), gap: i32) -> (i32, i32) {
    let (w, h) = size;
    let max_x = work.right - w;
    let x = if max_x < work.left {
        work.left
    } else {
        sel.left.clamp(work.left, max_x)
    };
    let y = if i64::from(sel.bottom) + i64::from(gap) + i64::from(h) <= i64::from(work.bottom) {
        sel.bottom + gap
    } else if i64::from(sel.top) - i64::from(gap) - i64::from(h) >= i64::from(work.top) {
        sel.top - gap - h
    } else {
        (work.bottom - h).max(work.top)
    };
    (x, y)
}

fn dip_px(dip: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    let v = (i64::from(dip) * i64::from(dpi) + 48) / 96;
    v as i32
}

fn px_dip(px: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    let v = (i64::from(px) * 96 + i64::from(dpi) / 2) / i64::from(dpi);
    v as i32
}

/// `lfHeight = -round(points * dpi / 72)`。
fn point_height(points: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    let px = (f64::from(points) * f64::from(dpi) / 72.0).round() as i32;
    -px
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::Paragraph;

    fn rc(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn place_below() {
        let (x, y) = place(rc(100, 100, 400, 180), rc(0, 0, 1000, 800), (300, 200), 8);
        assert_eq!((x, y), (100, 188));
    }

    #[test]
    fn place_above() {
        let (x, y) = place(rc(100, 700, 400, 760), rc(0, 0, 1000, 800), (300, 200), 8);
        assert_eq!((x, y), (100, 492));
    }

    #[test]
    fn place_neither_fits() {
        let (x, y) = place(rc(100, 300, 400, 500), rc(0, 0, 1000, 800), (300, 600), 8);
        assert_eq!((x, y), (100, 200));
        // 比工作区还高，贴住工作区顶边
        let (_, y) = place(rc(0, 0, 10, 10), rc(0, 0, 200, 100), (50, 150), 8);
        assert_eq!(y, 0);
    }

    #[test]
    fn place_clamps_to_work_edges() {
        let (x, _) = place(rc(900, 100, 980, 180), rc(0, 0, 1000, 800), (300, 100), 8);
        assert_eq!(x, 700);
        let (x, _) = place(rc(50, 100, 200, 180), rc(100, 50, 1000, 800), (300, 100), 8);
        assert_eq!(x, 100);
    }

    #[test]
    fn body_text_layout() {
        assert_eq!(body_text(true, None, &[]), "正在识别和翻译…");
        assert_eq!(
            body_text(false, Some("没有识别到文字"), &[]),
            "没有识别到文字"
        );
        let paras = vec![
            Paragraph {
                source: "Hello".into(),
                target: Some("你好".into()),
            },
            Paragraph {
                source: "a\nb".into(),
                target: None,
            },
        ];
        assert_eq!(
            body_text(false, Some("注意"), &paras),
            "注意\r\n\r\n你好\r\n\r\na\r\nb\r\n\r\n—— 原文 ——\r\n\r\nHello\r\n\r\na\r\nb"
        );
        let zh = vec![Paragraph {
            source: "甲".into(),
            target: None,
        }];
        assert_eq!(body_text(false, None, &zh), "甲");
    }
}
