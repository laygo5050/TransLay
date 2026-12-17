//! 盖在选区上的画布：显示原图或译文图，上面再画标注。
//! 屏幕上的窗口和 `compose` 的软件渲染走同一条路径。
//!
//! 窗口在遮罩创建时建好并藏着。渲染目标等到第一次显示才建，弹出遮罩时不建。

use std::rc::Rc;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, PCWSTR, Result, w};

use crate::annot::{
    self, Shape, arrow_too_short, caret_at, constrain_square, dedup_points, mosaic_cell,
    stroke_width, text_size,
};
use crate::capture::Image;
use crate::gfx::Gfx;
use crate::toolbar::Tool;

const CLASS: PCWSTR = w!("TransLay.Board");
const TIMER_CARET: usize = 1;
const CARET_MS: u32 = 500;

struct Editing {
    at: (f32, f32),
    text: String,
    cursor_on: bool,
}

enum Draft {
    Rect { a: (f32, f32), b: (f32, f32) },
    Ellipse { a: (f32, f32), b: (f32, f32) },
    Arrow { from: (f32, f32), to: (f32, f32) },
    Pen { points: Vec<(f32, f32)> },
    Mosaic { points: Vec<(f32, f32)> },
}

pub struct Board {
    hwnd: HWND,
    gfx: Rc<Gfx>,
    rt: Option<ID2D1HwndRenderTarget>,
    /// 底图在窗口渲染目标上的缓存。底图换了才重建。
    bmp: Option<ID2D1Bitmap>,
    base: Option<Image>,
    size: (u32, u32),
    visible: bool,
    shapes: Vec<Shape>,
    draft: Option<Draft>,
    editing: Option<Editing>,
    tool: Option<Tool>,
    color: u32,
    level: u8,
    scale: f32,
    cross: HCURSOR,
    ibeam: HCURSOR,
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
        let cross = unsafe { LoadCursorW(None, IDC_CROSS)? };
        let ibeam = unsafe { LoadCursorW(None, IDC_IBEAM)? };
        Ok(Board {
            hwnd,
            gfx,
            rt: None,
            bmp: None,
            base: None,
            size: (0, 0),
            visible: false,
            shapes: Vec::new(),
            draft: None,
            editing: None,
            tool: None,
            color: annot::DEFAULT_COLOR,
            level: annot::DEFAULT_LEVEL,
            scale: 1.0,
            cross,
            ibeam,
        })
    }

    /// 显示在 rect（虚拟桌面坐标）上，底图换成 base。base 的大小应等于 rect。
    /// 已经画过的标注留着，译文和原文切换也走这里或 `set_base`。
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

    /// 换底图，位置和大小不变。标注留在新底图上面。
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
        self.shapes.clear();
        self.draft = None;
        self.editing = None;
        self.tool = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_CARET);
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn is_hwnd(&self, hwnd: HWND) -> bool {
        hwnd == self.hwnd
    }

    pub fn tool(&self) -> Option<Tool> {
        self.tool
    }

    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    pub fn has_shapes(&self) -> bool {
        !self.shapes.is_empty()
    }

    /// 有已提交的标注，或者正在输入还没提交的文字。
    pub fn can_undo(&self) -> bool {
        self.editing.is_some() || !self.shapes.is_empty()
    }

    /// 换工具时提交正在输入的文字。颜色和粗细只影响之后的笔和还没提交的文字。
    pub fn set_tool(&mut self, tool: Option<Tool>, color: u32, level: u8, scale: f32) {
        if self.tool != tool {
            self.commit_text();
            self.draft = None;
            unsafe {
                if GetCapture() == self.hwnd {
                    let _ = ReleaseCapture();
                }
            }
        }
        self.tool = tool;
        self.set_style(color, level, scale);
    }

    pub fn set_style(&mut self, color: u32, level: u8, scale: f32) {
        self.color = color;
        self.level = level.min(2);
        self.scale = if scale > 0.0 { scale } else { 1.0 };
        if self.visible {
            self.redraw();
        }
    }

    /// 拖动过程中按住或松开 Shift 时重画预览（正方形 / 正圆约束）。
    pub fn refresh_draft(&mut self) {
        if self.visible && self.draft.is_some() {
            self.redraw();
        }
    }

    pub fn undo(&mut self) {
        if self.editing.is_some() {
            self.cancel_text();
            return;
        }
        self.shapes.pop();
        if self.visible {
            self.redraw();
        }
    }

    pub fn cancel_text(&mut self) {
        if self.editing.take().is_none() {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_CARET);
        }
        if self.visible {
            self.redraw();
        }
    }

    pub fn commit_text(&mut self) {
        let Some(ed) = self.editing.take() else {
            return;
        };
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_CARET);
        }
        if !ed.text.is_empty() {
            self.shapes.push(Shape::Text {
                at: ed.at,
                text: ed.text,
                color: self.color,
                size: text_size(self.level),
            });
        }
        if self.visible {
            self.redraw();
        }
    }

    pub fn insert_char(&mut self, ch: char) {
        let Some(ed) = &mut self.editing else {
            return;
        };
        ed.text.push(ch);
        ed.cursor_on = true;
        self.redraw();
    }

    pub fn backspace(&mut self) {
        let Some(ed) = &mut self.editing else {
            return;
        };
        ed.text.pop();
        ed.cursor_on = true;
        self.redraw();
    }

    pub fn blink(&mut self) {
        let Some(ed) = &mut self.editing else {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_CARET);
            }
            return;
        };
        ed.cursor_on = !ed.cursor_on;
        self.redraw();
    }

    /// 光标在遮罩客户区里的位置，给输入法候选框用。
    pub fn ime_point(&self, overlay: HWND) -> Option<POINT> {
        let ed = self.editing.as_ref()?;
        let c = caret_at(&self.gfx, ed.at, &ed.text, text_size(self.level));
        let mut pt = POINT {
            x: c.x.round() as i32,
            y: c.y.round() as i32,
        };
        unsafe {
            if !ClientToScreen(self.hwnd, &mut pt).as_bool() {
                return None;
            }
            if !ScreenToClient(overlay, &mut pt).as_bool() {
                return None;
            }
        }
        Some(pt)
    }

    /// 绘图工具用十字，文字用 I 形。没有工具时留给窗口类的箭头。
    pub fn apply_cursor(&self) -> bool {
        let cursor = match self.tool {
            Some(Tool::Text) => self.ibeam,
            Some(_) => self.cross,
            None => return false,
        };
        unsafe {
            SetCursor(Some(cursor));
        }
        true
    }

    pub fn handle_mouse(&mut self, msg: u32, lparam: LPARAM) {
        if !self.visible {
            return;
        }
        match msg {
            WM_LBUTTONDOWN => self.mouse_down(lparam),
            WM_MOUSEMOVE => self.mouse_move(lparam),
            WM_LBUTTONUP => self.mouse_up(),
            WM_CAPTURECHANGED if self.draft.is_some() => self.mouse_up(),
            _ => {}
        }
    }

    /// 按当前显示的内容合成一张图：底图、已提交的标注、正在输入的文字。不含光标和没松手的笔。
    pub fn compose(&self) -> Result<Image> {
        let base = self.base.as_ref().ok_or_else(|| Error::from(E_FAIL))?;
        let (w, h) = (base.width, base.height);
        let canvas = crate::gfx::Canvas::new(&self.gfx, w as i32, h as i32, false)?;
        let bmp = bitmap_from(&canvas.rt, base)?;
        let mut shapes = self.shapes.clone();
        if let Some(text) = self.live_text() {
            shapes.push(text);
        }
        unsafe { canvas.rt.BeginDraw() };
        draw_base(&canvas.rt, &bmp, w as f32, h as f32);
        annot::draw(&canvas.rt, &self.gfx, base, &shapes);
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

    fn stroke(&self) -> f32 {
        stroke_width(self.level, self.scale)
    }

    fn pointer(&self, lparam: LPARAM) -> (f32, f32) {
        let x = (lparam.0 & 0xFFFF) as i16 as i32 as f32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 as f32;
        (
            x.clamp(0.0, self.size.0 as f32),
            y.clamp(0.0, self.size.1 as f32),
        )
    }

    fn mouse_down(&mut self, lparam: LPARAM) {
        let pt = self.pointer(lparam);
        match self.tool {
            Some(Tool::Text) => {
                self.commit_text();
                self.editing = Some(Editing {
                    at: pt,
                    text: String::new(),
                    cursor_on: true,
                });
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_CARET, CARET_MS, None);
                }
                self.redraw();
            }
            Some(Tool::Rect) => self.begin(Draft::Rect { a: pt, b: pt }),
            Some(Tool::Ellipse) => self.begin(Draft::Ellipse { a: pt, b: pt }),
            Some(Tool::Arrow) => self.begin(Draft::Arrow { from: pt, to: pt }),
            Some(Tool::Pen) => self.begin(Draft::Pen { points: vec![pt] }),
            Some(Tool::Mosaic) => self.begin(Draft::Mosaic { points: vec![pt] }),
            None => {}
        }
    }

    fn begin(&mut self, draft: Draft) {
        self.draft = Some(draft);
        unsafe {
            SetCapture(self.hwnd);
        }
        self.redraw();
    }

    fn mouse_move(&mut self, lparam: LPARAM) {
        if self.draft.is_none() {
            return;
        }
        let pt = self.pointer(lparam);
        match self.draft.as_mut() {
            Some(Draft::Rect { b, .. } | Draft::Ellipse { b, .. }) => *b = pt,
            Some(Draft::Arrow { to, .. }) => *to = pt,
            Some(Draft::Pen { points } | Draft::Mosaic { points }) => {
                if points.last().copied() != Some(pt) {
                    points.push(pt);
                }
            }
            None => return,
        }
        self.redraw();
    }

    fn mouse_up(&mut self) {
        if self.draft.is_none() {
            return;
        }
        if let Some(shape) = self.draft.take().and_then(|d| self.shape_from(&d)) {
            self.shapes.push(shape);
        }
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
        self.redraw();
    }

    fn shape_from(&self, draft: &Draft) -> Option<Shape> {
        let shift = shift_down();
        match draft {
            Draft::Rect { a, b } | Draft::Ellipse { a, b } => {
                let b = if shift { constrain_square(*a, *b) } else { *b };
                if (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5 {
                    return None;
                }
                let color = self.color;
                let width = self.stroke();
                if matches!(draft, Draft::Ellipse { .. }) {
                    Some(Shape::Ellipse {
                        a: *a,
                        b,
                        color,
                        width,
                    })
                } else {
                    Some(Shape::Rect {
                        a: *a,
                        b,
                        color,
                        width,
                    })
                }
            }
            Draft::Arrow { from, to } => {
                if arrow_too_short(*from, *to) {
                    return None;
                }
                Some(Shape::Arrow {
                    from: *from,
                    to: *to,
                    color: self.color,
                    width: self.stroke(),
                })
            }
            Draft::Pen { points } => {
                let points = dedup_points(points);
                if points.is_empty() {
                    return None;
                }
                Some(Shape::Pen {
                    points,
                    color: self.color,
                    width: self.stroke(),
                })
            }
            Draft::Mosaic { points } => {
                let points = dedup_points(points);
                if points.is_empty() {
                    return None;
                }
                let cell = mosaic_cell(self.level);
                Some(Shape::Mosaic {
                    points,
                    cell,
                    width: cell as f32 * 3.0,
                })
            }
        }
    }

    fn preview_shape(&self) -> Option<Shape> {
        self.draft.as_ref().and_then(|d| self.shape_from(d))
    }

    fn live_text(&self) -> Option<Shape> {
        let ed = self.editing.as_ref()?;
        if ed.text.is_empty() {
            return None;
        }
        Some(Shape::Text {
            at: ed.at,
            text: ed.text.clone(),
            color: self.color,
            size: text_size(self.level),
        })
    }

    fn caret_line(&self) -> Option<(f32, f32, f32, u32)> {
        let ed = self.editing.as_ref()?;
        if !ed.cursor_on {
            return None;
        }
        let c = caret_at(&self.gfx, ed.at, &ed.text, text_size(self.level));
        Some((c.x, c.y, c.h, self.color))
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
        let preview = self.preview_shape();
        let live = self.live_text();
        let caret = self.caret_line();
        let rt = self.rt.as_ref().unwrap();
        let bmp = self.bmp.as_ref().unwrap();
        unsafe { rt.BeginDraw() };
        draw_base(rt, bmp, w as f32, h as f32);
        let base = self.base.as_ref().unwrap();
        annot::draw(rt, &self.gfx, base, &self.shapes);
        if let Some(shape) = &preview {
            annot::draw(rt, &self.gfx, base, std::slice::from_ref(shape));
        }
        if let Some(shape) = &live {
            annot::draw(rt, &self.gfx, base, std::slice::from_ref(shape));
        }
        if let Some((x, y, ch, color)) = caret
            && let Ok(brush) = solid(rt, color)
        {
            let rect = crate::gfx::rect_f(x, y, x + 1.0, y + ch);
            unsafe {
                rt.FillRectangle(&rect, &brush);
            }
        }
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
            let _ = KillTimer(Some(hwnd), TIMER_CARET);
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn shift_down() -> bool {
    unsafe { GetKeyState(i32::from(VK_SHIFT.0)) < 0 }
}

fn solid(rt: &ID2D1RenderTarget, rgb: u32) -> Result<ID2D1SolidColorBrush> {
    unsafe { rt.CreateSolidColorBrush(&crate::gfx::hex(rgb, 1.0), None) }
}

/// 屏幕上的窗口和 `compose` 的 DC 渲染目标都先把底图铺满，标注画在上面。
fn draw_base(rt: &ID2D1RenderTarget, base: &ID2D1Bitmap, width: f32, height: f32) {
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
            // 没选工具时双击复制。选了工具时这次点击已经在按下里处理过。
            if crate::app::with_app(|app| app.on_board_double_click(hwnd)).is_none() {
                eprintln!("[board] copy dropped, app busy");
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let client = (lparam.0 & 0xFFFF) as u32 == HTCLIENT;
            let handled = client
                && crate::app::with_app(|app| app.on_board_msg(hwnd, msg, wparam, lparam))
                    .unwrap_or(false);
            if handled {
                LRESULT(1)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_CAPTURECHANGED | WM_TIMER => {
            if crate::app::with_app(|app| app.on_board_msg(hwnd, msg, wparam, lparam)).is_none() {
                eprintln!("[board] input dropped, app busy");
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
        WM_RBUTTONDOWN | WM_RBUTTONUP => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
