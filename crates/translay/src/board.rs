//! 盖在选区上的画布：显示原图或译文图。标注（下一个任务）和底图画在同一个函数里，
//! 屏幕上的窗口和 `compose` 的软件渲染走同一条路径。
//!
//! 窗口在遮罩创建时建好并藏着。渲染目标等到第一次显示才建，弹出遮罩时不建。

use std::rc::Rc;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, PCWSTR, Result, w};

use crate::capture::Image;
use crate::gfx::Gfx;

const CLASS: PCWSTR = w!("TransLay.Board");

pub struct Board {
    hwnd: HWND,
    gfx: Rc<Gfx>,
    rt: Option<ID2D1HwndRenderTarget>,
    /// 底图在窗口渲染目标上的缓存。底图换了才重建。
    bmp: Option<ID2D1Bitmap>,
    base: Option<Image>,
    size: (u32, u32),
    visible: bool,
}

impl Board {
    pub fn new(hinst: HINSTANCE, gfx: Rc<Gfx>) -> Result<Board> {
        unsafe { register_class(hinst)? };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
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
            )?
        };
        Ok(Board {
            hwnd,
            gfx,
            rt: None,
            bmp: None,
            base: None,
            size: (0, 0),
            visible: false,
        })
    }

    /// 显示在 rect（虚拟桌面坐标）上，底图换成 base。base 的大小应等于 rect。
    pub fn show(&mut self, rect: RECT, base: Image) {
        let w = (rect.right - rect.left).max(0) as u32;
        let h = (rect.bottom - rect.top).max(0) as u32;
        if w == 0 || h == 0 {
            eprintln!("[board] empty rect");
            return;
        }
        if base.width != w || base.height != h {
            eprintln!(
                "[board] base {}x{} != rect {w}x{h}",
                base.width, base.height
            );
        }
        let size_changed = self.size != (w, h);
        self.size = (w, h);
        self.base = Some(base);
        self.bmp = None;
        unsafe {
            if let Err(e) = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ) {
                eprintln!("[board] show failed: {e}");
                return;
            }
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
        self.visible = true;
        self.redraw();
    }

    /// 换底图，位置和大小不变。
    pub fn set_base(&mut self, base: Image) {
        if let Some((w, h)) = self.size()
            && (base.width != w || base.height != h)
        {
            eprintln!("[board] set_base {}x{} != {w}x{h}", base.width, base.height);
        }
        self.base = Some(base);
        self.bmp = None;
        if self.visible {
            self.redraw();
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 按当前显示的内容合成一张图（底图，0010 再加上标注）。软件渲染，1:1。
    pub fn compose(&self) -> Result<Image> {
        let base = self.base.as_ref().ok_or_else(|| Error::from(E_FAIL))?;
        let (w, h) = (base.width, base.height);
        let canvas = crate::gfx::Canvas::new(&self.gfx, w as i32, h as i32, false)?;
        let bmp = bitmap_from(&canvas.rt, base)?;
        unsafe { canvas.rt.BeginDraw() };
        draw(&canvas.rt, &bmp, w as f32, h as f32);
        unsafe { canvas.rt.EndDraw(None, None)? };
        let mut data = canvas.pixels().to_vec();
        for px in data.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Ok(Image {
            width: w,
            height: h,
            data,
        })
    }

    /// WM_PAINT 时重画。返回 false 表示这不是画布窗口。
    pub fn paint(&mut self, hwnd: HWND) -> bool {
        if hwnd != self.hwnd {
            return false;
        }
        self.redraw();
        true
    }

    fn size(&self) -> Option<(u32, u32)> {
        (self.size.0 > 0 && self.size.1 > 0).then_some(self.size)
    }

    fn drop_target(&mut self) {
        self.bmp = None;
        self.rt = None;
    }

    fn ensure_target(&mut self) -> Result<()> {
        if self.rt.is_some() {
            return Ok(());
        }
        let (w, h) = self.size().ok_or_else(|| Error::from(E_FAIL))?;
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
        unsafe {
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        self.rt = Some(rt);
        self.bmp = None;
        Ok(())
    }

    fn redraw(&mut self) {
        if self.base.is_none() {
            return;
        }
        if self.ensure_target().is_err() {
            eprintln!("[board] render target failed");
            return;
        }
        let (w, h) = self.size;
        if self.bmp.is_none() {
            let bmp = {
                let Some(base) = self.base.as_ref() else {
                    return;
                };
                let Some(rt) = self.rt.as_ref() else {
                    return;
                };
                match bitmap_from(rt, base) {
                    Ok(bmp) => bmp,
                    Err(e) => {
                        eprintln!("[board] bitmap failed: {e}");
                        return;
                    }
                }
            };
            self.bmp = Some(bmp);
        }
        let rt = self.rt.as_ref().unwrap();
        let bmp = self.bmp.as_ref().unwrap();
        unsafe { rt.BeginDraw() };
        draw(rt, bmp, w as f32, h as f32);
        match unsafe { rt.EndDraw(None, None) } {
            Err(e) if e.code() == D2DERR_RECREATE_TARGET => {
                self.drop_target();
            }
            Err(e) => eprintln!("[board] draw failed: {e}"),
            Ok(()) => {}
        }
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        self.drop_target();
        if self.hwnd.0.is_null() {
            return;
        }
        let hwnd = self.hwnd;
        self.hwnd = HWND(std::ptr::null_mut());
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// 屏幕上的窗口和 `compose` 的 DC 渲染目标都调这里。
/// 底图铺满。0010 的标注画在底图上面。
fn draw(rt: &ID2D1RenderTarget, base: &ID2D1Bitmap, width: f32, height: f32) {
    unsafe {
        let dest = crate::gfx::rect_f(0.0, 0.0, width, height);
        rt.DrawBitmap(
            base,
            Some(&dest),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
        );
    }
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

unsafe fn register_class(hinst: HINSTANCE) -> Result<()> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(board_proc),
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

unsafe extern "system" fn board_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // 不拿走键盘焦点，Esc、回车仍然发给遮罩。
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DPICHANGED => LRESULT(0),
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDBLCLK => {
            // 双击 = 复制当前画面，和回车一样。其他点击不做事。
            if crate::app::with_app(|app| app.on_board_copy()).is_none() {
                eprintln!("[board] copy dropped, app busy");
            }
            LRESULT(0)
        }
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _hdc = BeginPaint(hwnd, &mut ps);
                let _ = crate::app::with_app(|app| app.paint_board(hwnd));
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MOUSEMOVE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
