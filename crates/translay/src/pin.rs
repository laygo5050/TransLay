//! 钉在屏幕上的贴图窗口：支持同时存在多个，左键拖动、滚轮缩放、双击/Esc 关闭、右键菜单。

use std::rc::Rc;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

use crate::capture::Image;
use crate::gfx::{self, Gfx};

const CLASS: PCWSTR = w!("TransLay.Pin");

const MIN_SCALE: f32 = 0.25;
const MAX_SCALE: f32 = 4.0;
const ZOOM_STEP: f32 = 1.1;

const ID_PIN_COPY: u32 = 1;
const ID_PIN_SAVE: u32 = 2;
const ID_PIN_RESET: u32 = 3;
const ID_PIN_CLOSE: u32 = 4;
const ID_PIN_CLOSE_ALL: u32 = 5;

pub enum PinAction {
    Save(Image),
}

pub struct PinManager {
    hinst: HINSTANCE,
    gfx: Rc<Gfx>,
    pins: Vec<PinWindow>,
}

struct PinWindow {
    hwnd: HWND,
    gfx: Rc<Gfx>,
    image: Image,
    scale: f32,
    size: (u32, u32),
    rt: Option<ID2D1HwndRenderTarget>,
    bmp: Option<ID2D1Bitmap>,
    /// 左键拖动中：鼠标相对窗口左上角的偏移（屏幕像素）。
    drag_offset: Option<(i32, i32)>,
}

impl PinManager {
    pub fn new(hinst: HINSTANCE, gfx: Rc<Gfx>) -> Result<Self> {
        unsafe { register_class(hinst)? };
        Ok(Self {
            hinst,
            gfx,
            pins: Vec::new(),
        })
    }

    pub fn count(&self) -> usize {
        self.pins.len()
    }

    pub fn contains(&self, hwnd: HWND) -> bool {
        self.pins.iter().any(|p| p.hwnd == hwnd)
    }

    pub fn add(&mut self, rect: RECT, image: Image) {
        match PinWindow::new(self.hinst, self.gfx.clone(), rect, image) {
            Ok(pin) => self.pins.push(pin),
            Err(e) => eprintln!("[pin] create failed: {e}"),
        }
    }

    pub fn close(&mut self, hwnd: HWND) {
        self.pins.retain(|p| p.hwnd != hwnd);
    }

    pub fn close_all(&mut self) {
        self.pins.clear();
    }

    pub fn paint(&mut self, hwnd: HWND) -> bool {
        let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
            return false;
        };
        pin.redraw();
        true
    }

    pub fn on_mouse(&mut self, hwnd: HWND, msg: u32, _lparam: LPARAM) {
        let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
            return;
        };
        pin.handle_mouse(msg);
    }

    pub fn on_wheel(&mut self, hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
        let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
            return;
        };
        let delta = ((wparam.0 >> 16) as i16) as i32;
        let anchor = (
            (lparam.0 & 0xFFFF) as i16 as i32,
            ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
        );
        pin.zoom(anchor, delta);
    }

    pub fn command(&mut self, hwnd: HWND, wparam: WPARAM) -> Option<PinAction> {
        let id = wparam.0 as u16 as u32;
        match id {
            ID_PIN_COPY => {
                if let Some(pin) = self.pins.iter().find(|p| p.hwnd == hwnd)
                    && let Err(e) = crate::clipboard::copy_image(hwnd, &pin.image)
                {
                    eprintln!("[pin] copy failed: {e}");
                }
                None
            }
            ID_PIN_SAVE => {
                let pin = self.pins.iter().find(|p| p.hwnd == hwnd)?;
                Some(PinAction::Save(Image {
                    width: pin.image.width,
                    height: pin.image.height,
                    data: pin.image.data.clone(),
                }))
            }
            ID_PIN_RESET => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    pin.reset_size();
                }
                None
            }
            ID_PIN_CLOSE => {
                self.close(hwnd);
                None
            }
            ID_PIN_CLOSE_ALL => {
                self.close_all();
                None
            }
            _ => None,
        }
    }
}

impl PinWindow {
    fn new(hinst: HINSTANCE, gfx: Rc<Gfx>, rect: RECT, image: Image) -> Result<Self> {
        let w = image.width.max(1);
        let h = image.height.max(1);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("TransLay Pin"),
                WS_POPUP,
                rect.left,
                rect.top,
                w as i32,
                h as i32,
                None,
                None,
                Some(hinst),
                None,
            )?
        };
        let mut pin = Self {
            hwnd,
            gfx,
            image,
            scale: 1.0,
            size: (w, h),
            rt: None,
            bmp: None,
            drag_offset: None,
        };
        pin.redraw();
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        Ok(pin)
    }

    fn handle_mouse(&mut self, msg: u32) {
        match msg {
            WM_LBUTTONDOWN => {
                let mut cur = POINT::default();
                let mut wr = RECT::default();
                unsafe {
                    if GetCursorPos(&mut cur).is_ok() && GetWindowRect(self.hwnd, &mut wr).is_ok() {
                        self.drag_offset = Some((cur.x - wr.left, cur.y - wr.top));
                        SetCapture(self.hwnd);
                    }
                }
            }
            WM_MOUSEMOVE => {
                let Some((ox, oy)) = self.drag_offset else {
                    return;
                };
                let mut cur = POINT::default();
                unsafe {
                    if GetCursorPos(&mut cur).is_ok() {
                        let _ = SetWindowPos(
                            self.hwnd,
                            None,
                            cur.x - ox,
                            cur.y - oy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                if self.drag_offset.take().is_some() {
                    unsafe {
                        if GetCapture() == self.hwnd {
                            let _ = ReleaseCapture();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn zoom(&mut self, anchor: (i32, i32), delta: i32) {
        let mut cur = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut cur) }.is_err() {
            return;
        }
        let (new_scale, next) = zoom_rect(
            cur,
            (self.image.width, self.image.height),
            anchor,
            self.scale,
            delta,
        );
        self.apply_rect(new_scale, next);
    }

    fn reset_size(&mut self) {
        let mut cur = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut cur) }.is_err() {
            return;
        }
        let next = RECT {
            left: cur.left,
            top: cur.top,
            right: cur.left + self.image.width as i32,
            bottom: cur.top + self.image.height as i32,
        };
        self.apply_rect(1.0, next);
    }

    fn apply_rect(&mut self, scale: f32, rect: RECT) {
        let w = (rect.right - rect.left).max(1) as u32;
        let h = (rect.bottom - rect.top).max(1) as u32;
        let size_changed = self.size != (w, h);
        self.scale = scale;
        self.size = (w, h);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                w as i32,
                h as i32,
                SWP_NOACTIVATE,
            );
        }
        if size_changed && let Some(rt) = &self.rt {
            let size = D2D_SIZE_U {
                width: w,
                height: h,
            };
            if unsafe { rt.Resize(&size) }.is_err() {
                self.drop_target();
            }
        }
        self.redraw();
    }

    fn drop_target(&mut self) {
        self.bmp = None;
        self.rt = None;
    }

    fn ensure_target(&mut self) -> Result<()> {
        if self.rt.is_some() {
            return Ok(());
        }
        let (w, h) = (self.size.0.max(1), self.size.1.max(1));
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: self.hwnd,
            pixelSize: D2D_SIZE_U {
                width: w,
                height: h,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let rt = unsafe { self.gfx.d2d.CreateHwndRenderTarget(&props, &hwnd_props)? };
        self.rt = Some(rt);
        self.bmp = None;
        Ok(())
    }

    fn redraw(&mut self) {
        if self.ensure_target().is_err() {
            return;
        }
        if self.bmp.is_none() {
            let Some(rt) = self.rt.as_ref() else {
                return;
            };
            match bitmap_from(rt, &self.image) {
                Ok(bmp) => self.bmp = Some(bmp),
                Err(e) => {
                    eprintln!("[pin] bitmap failed: {e}");
                    return;
                }
            }
        }
        let rt = self.rt.as_ref().unwrap();
        let bmp = self.bmp.as_ref().unwrap();
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let mode = if (self.scale - 1.0).abs() < 0.01
            && self.size == (self.image.width, self.image.height)
        {
            D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
        } else {
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR
        };
        let dest = gfx::rect_f(0.0, 0.0, w, h);
        unsafe { rt.BeginDraw() };
        unsafe {
            rt.DrawBitmap(bmp, Some(&dest), 1.0, mode, None);
        }
        if let Ok(outer) = unsafe { rt.CreateSolidColorBrush(&gfx::hex(0x000000, 0.35), None) } {
            let r = gfx::rect_f(0.5, 0.5, (w - 0.5).max(0.5), (h - 0.5).max(0.5));
            unsafe { rt.DrawRectangle(&r, &outer, 1.0, None) };
        }
        if w >= 6.0
            && h >= 6.0
            && let Ok(inner) = unsafe { rt.CreateSolidColorBrush(&gfx::hex(0xFFFFFF, 0.30), None) }
        {
            let r = gfx::rect_f(1.5, 1.5, w - 1.5, h - 1.5);
            unsafe { rt.DrawRectangle(&r, &inner, 1.0, None) };
        }
        match unsafe { rt.EndDraw(None, None) } {
            Err(e) if e.code() == D2DERR_RECREATE_TARGET => {
                self.drop_target();
            }
            Err(e) => eprintln!("[pin] draw failed: {e}"),
            Ok(()) => {}
        }
    }
}

impl Drop for PinWindow {
    fn drop(&mut self) {
        self.drop_target();
        if self.hwnd.0.is_null() {
            return;
        }
        let hwnd = self.hwnd;
        self.hwnd = HWND(std::ptr::null_mut());
        unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// 按鼠标滚轮格数和光标锚点计算缩放后的比例与新窗口矩形。
fn zoom_rect(
    cur: RECT,
    orig: (u32, u32),
    anchor: (i32, i32),
    cur_scale: f32,
    wheel_delta: i32,
) -> (f32, RECT) {
    if wheel_delta == 0 || orig.0 == 0 || orig.1 == 0 {
        return (cur_scale, cur);
    }
    let factor = ZOOM_STEP.powf(wheel_delta as f32 / 120.0);
    let min_scale = MIN_SCALE.max(32.0 / orig.0.max(orig.1) as f32).min(1.0);
    let new_scale = (cur_scale * factor).clamp(min_scale, MAX_SCALE);
    let new_w = ((orig.0 as f32 * new_scale).round() as i32).max(1);
    let new_h = ((orig.1 as f32 * new_scale).round() as i32).max(1);

    let cur_w = (cur.right - cur.left).max(1) as f32;
    let cur_h = (cur.bottom - cur.top).max(1) as f32;
    let fx = ((anchor.0 - cur.left) as f32 / cur_w).clamp(0.0, 1.0);
    let fy = ((anchor.1 - cur.top) as f32 / cur_h).clamp(0.0, 1.0);

    let left = anchor.0 - (fx * new_w as f32).round() as i32;
    let top = anchor.1 - (fy * new_h as f32).round() as i32;
    (
        new_scale,
        RECT {
            left,
            top,
            right: left + new_w,
            bottom: top + new_h,
        },
    )
}

fn bitmap_from(rt: &ID2D1RenderTarget, img: &Image) -> Result<ID2D1Bitmap> {
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    unsafe {
        rt.CreateBitmap(
            D2D_SIZE_U {
                width: img.width,
                height: img.height,
            },
            Some(img.data.as_ptr().cast()),
            img.width * 4,
            &props,
        )
    }
}

fn popup_menu(hwnd: HWND, x: i32, y: i32, pin_count: usize) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(menu, MF_STRING, ID_PIN_COPY as usize, w!("复制图片"));
        let _ = AppendMenuW(menu, MF_STRING, ID_PIN_SAVE as usize, w!("保存为 PNG…"));
        let _ = AppendMenuW(menu, MF_STRING, ID_PIN_RESET as usize, w!("恢复 100% 大小"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
        let _ = AppendMenuW(menu, MF_STRING, ID_PIN_CLOSE as usize, w!("关闭此贴图"));
        if pin_count > 1 {
            let label = HSTRING::from(format!("关闭全部贴图 ({pin_count})"));
            let _ = AppendMenuW(menu, MF_STRING, ID_PIN_CLOSE_ALL as usize, &label);
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, x, y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

unsafe fn register_class(hinst: HINSTANCE) -> Result<()> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(pin_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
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

unsafe extern "system" fn pin_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DPICHANGED => LRESULT(0),
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_CAPTURECHANGED => {
            let _ = crate::app::with_app(|app| app.on_pin_mouse(hwnd, msg, lparam));
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let _ = crate::app::with_app(|app| app.close_pin(hwnd));
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let _ = crate::app::with_app(|app| app.on_pin_wheel(hwnd, wparam, lparam));
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if VIRTUAL_KEY(wparam.0 as u16) == VK_ESCAPE {
                let _ = crate::app::with_app(|app| app.close_pin(hwnd));
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let count = crate::app::with_app(|app| app.pin_menu_count(hwnd)).flatten();
            if let Some(count) = count {
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                }
                popup_menu(hwnd, pt.x, pt.y, count);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let _ = crate::app::with_app(|app| app.on_pin_command(hwnd, wparam));
            LRESULT(0)
        }
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _hdc = BeginPaint(hwnd, &mut ps);
                let _ = crate::app::with_app(|app| app.paint_pin(hwnd));
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rc(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn wheel_zoom_preserves_anchor_and_clamps_bounds() {
        let orig = (200, 100);
        let cur = rc(100, 100, 300, 200);
        // 光标在正中心 (200, 150)，放大一格后中心不变
        let (s1, r1) = zoom_rect(cur, orig, (200, 150), 1.0, 120);
        assert!((s1 - 1.1).abs() < 1e-4);
        assert_eq!(r1.right - r1.left, 220);
        assert_eq!(r1.bottom - r1.top, 110);
        assert_eq!((r1.left + r1.right) / 2, 200);
        assert_eq!((r1.top + r1.bottom) / 2, 150);

        // 连续放大不超过 MAX_SCALE (4.0)
        let (s_max, r_max) = zoom_rect(cur, orig, (100, 100), 3.9, 1200);
        assert_eq!(s_max, MAX_SCALE);
        assert_eq!(r_max.right - r_max.left, 800);
        assert_eq!(r_max.bottom - r_max.top, 400);
        assert_eq!((r_max.left, r_max.top), (100, 100));

        // 连续缩小不低于 MIN_SCALE (0.25)
        let (s_min, r_min) = zoom_rect(cur, orig, (100, 100), 0.26, -1200);
        assert_eq!(s_min, MIN_SCALE);
        assert_eq!(r_min.right - r_min.left, 50);
        assert_eq!(r_min.bottom - r_min.top, 25);
    }
}
