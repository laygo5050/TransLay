//! 截图遮罩：每块显示器一个常驻的置顶窗口，各带一条 FLIP_DISCARD 交换链。
//!
//! 按热键时抓下每块屏幕，用着色器画成变暗的画面再显示窗口；用户拖动鼠标框选，选区内保持原亮度并画边框。
//! 选区用虚拟桌面坐标（物理像素），可以跨显示器，每个窗口只画落在自己屏幕上的那部分。
//! 窗口按屏幕分开，而不是一个窗口盖住整个虚拟桌面：每块屏幕能用自己所在显卡的设备、自己的 DPI，
//! 显存也只占各屏幕大小之和，不是外接矩形那么大。
//!
//! 设备、交换链、着色器都在启动时建好，所以弹出时只需要抓一帧、画一次。
//! 收起后闲置一段时间，主窗口会把整个遮罩释放掉（深度休眠，见 app.rs），下次按热键或按下 Win+Shift 时再建。
//! 按键到屏幕出现画面的时间（60Hz 屏实测中位数约 20ms）主要取决于 DWM 在哪次刷新合成，
//! 再压缩程序内的耗时也不会更早出现，见 docs/ARCHITECTURE.md 的"性能实测"。

use std::rc::Rc;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::Ime::{
    CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_POINT, COMPOSITIONFORM, ImmGetContext, ImmReleaseContext,
    ImmSetCandidateWindow, ImmSetCompositionWindow,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Interface, PCSTR, PCWSTR, Result, s, w};

use crate::board::Board;
use crate::capture::{self, Capture, Image};
use crate::gfx::Gfx;
use crate::toolbar::{Tool, Toolbar, ToolbarCmd, TranslateState};
use crate::worker::{Outcome, Paragraph};

const CLASS: PCWSTR = w!("TransLay.Overlay");
/// 选区外画面的亮度系数，和原型一致。
const DIM: f32 = 0.57;
/// 拖出的选区宽高都不小于这个值（像素）才算数，否则当成误点。
const MIN_SIZE: i32 = 3;

const SHADER: &str = r#"
cbuffer Params : register(b0) {
    float4 sel;    // 选区 left, top, right, bottom（本屏幕内的像素坐标，右、下不含）；right <= left 表示没有选区
    float4 style;  // x: 选区外的亮度系数，y: 边框宽度（像素）
    int4 tx;       // 屏幕转了方向时截屏纹理仍是面板原本的方向，像素 p 在纹理里的位置是
    int4 ty;       // (tx.x*p.x + tx.y*p.y + tx.z, ty.x*p.x + ty.y*p.y + ty.z)
};
Texture2D shot : register(t0);

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

float4 ps(float4 pos : SV_Position) : SV_Target {
    int2 ip = int2(pos.xy);
    int2 t = int2(tx.x * ip.x + tx.y * ip.y + tx.z, ty.x * ip.x + ty.y * ip.y + ty.z);
    float3 c = shot.Load(int3(t, 0)).rgb;
    float2 p = pos.xy;
    if (sel.z > sel.x) {
        if (p.x >= sel.x && p.x < sel.z && p.y >= sel.y && p.y < sel.w)
            return float4(c, 1);
        float b = style.y;
        if (p.x >= sel.x - b && p.x < sel.z + b && p.y >= sel.y - b && p.y < sel.w + b)
            return float4(0.0, 0.47, 0.84, 1);
    }
    return float4(c * style.x, 1);
}
"#;

/// 和着色器里的 cbuffer Params 对应。
#[repr(C)]
struct Params {
    sel: [f32; 4],
    style: [f32; 4],
    tx: [i32; 4],
    ty: [i32; 4],
}

/// 编译好的着色器字节码，各屏幕的设备共用。
struct Shaders {
    vs: Vec<u8>,
    ps: Vec<u8>,
}

/// 第一次建遮罩时编译，之后休眠唤醒、显示设置变化重建都直接用，省掉每次几毫秒的编译。
static SHADERS: std::sync::OnceLock<Shaders> = std::sync::OnceLock::new();

fn shaders() -> Result<&'static Shaders> {
    if let Some(s) = SHADERS.get() {
        return Ok(s);
    }
    let compiled = Shaders {
        vs: compile(s!("vs"), s!("vs_4_0"))?,
        ps: compile(s!("ps"), s!("ps_4_0"))?,
    };
    Ok(SHADERS.get_or_init(|| compiled))
}

#[derive(Clone, Copy, PartialEq)]
enum Sel {
    None,
    /// 坐标都是虚拟桌面坐标。
    Dragging {
        anchor: (i32, i32),
        cur: (i32, i32),
    },
    Done(RECT),
}

/// 框选后按 T 或点「翻译」：遮罩不收，把选区图片交给主窗口去识别翻译。
pub struct TranslateRequest {
    pub rect: RECT,
    pub image: Image,
    /// 选区右下角所在屏幕的 DPI。
    pub dpi: u32,
}

/// 一次翻译进行到哪一步。Busy 里的 0 表示主窗口还没分配 id。
enum Phase {
    Idle,
    Busy(u64),
    Done { original: bool },
    Failed,
}

pub struct Overlay {
    screens: Vec<Screen>,
    /// 建遮罩时各显示器的位置。弹出前和当前的比一比，不一样就说明错过了显示设置变化，要重建。
    layout: Vec<RECT>,
    /// 所有屏幕的外接矩形，虚拟桌面坐标。
    bounds: RECT,
    sel: Sel,
    visible: bool,
    request: Option<TranslateRequest>,
    /// 按下 T 的时刻，主窗口用来记从按键到译文显示的耗时。
    request_at: Option<Instant>,
    /// 主线程共用的 Direct2D 工厂。按钮栏、画布、提示各持一份引用，这里留着是这份工厂的所有者。
    #[allow(dead_code)]
    gfx: Rc<Gfx>,
    toolbar: Toolbar,
    board: Board,
    phase: Phase,
    /// 点翻译时留下的原图，用来和译文切换。
    original: Option<Image>,
    /// 译文图，以及每段有译文用译文、否则原文、段与段之间换行的文字。
    translated: Option<(Image, String)>,
    /// 保存：收起遮罩前合成好的图，主窗口拿去弹对话框。
    to_save: Option<Image>,
    /// 钉住：收起遮罩前合成好的选区位置和图，主窗口拿去创建贴图窗口。
    to_pin: Option<(RECT, Image)>,
    /// 缓存 WM_CHAR 收到的 UTF-16 高代理项，等低代理项到达再拼出完整字符。
    pending_surrogate: Option<u16>,
    /// 本次弹出时鼠标所在的屏幕索引（提前计算用）。
    active_screen: usize,
    /// 拖动或定下选区时通知后台提前识别完整落入其中的行。
    precompute_hint: Option<RECT>,
    last_hint_at: Option<Instant>,
    active_translate_id: u64,
}

/// 一块显示器上的遮罩窗口，以及它的截屏和交换链。
struct Screen {
    hwnd: HWND,
    cap: Capture,
    swap: IDXGISwapChain1,
    rtv: ID3D11RenderTargetView,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    params: ID3D11Buffer,
    /// 截屏纹理和它的着色器视图；纹理换了（分辨率变化）就重建视图。
    srv: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    border: f32,
    /// 上次画上去的选区（本屏幕内坐标），选区没碰到这块屏幕时为 None。没变就不用重画。
    drawn: Option<RECT>,
}

impl Overlay {
    pub fn new(hinst: HINSTANCE) -> Result<Self> {
        let t0 = Instant::now();
        // 先记布局再枚举 DXGI：万一两者之间显示设置变了，弹出前的比对会发现
        let layout = capture::monitor_rects();
        let caps = capture::capture_all()?;
        let t_caps = Instant::now();
        unsafe { register_class(hinst)? };
        let shaders = shaders()?;
        let mut screens = Vec::new();
        let mut last_err = None;
        for cap in caps {
            let name = cap.name.clone();
            match unsafe { Screen::new(hinst, cap, shaders) } {
                Ok(s) => screens.push(s),
                Err(e) => {
                    eprintln!("[overlay] skip {name}: {e}");
                    last_err = Some(e);
                }
            }
        }
        if screens.is_empty() {
            return Err(last_err.unwrap_or_else(|| E_FAIL.into()));
        }
        let t_screens = Instant::now();
        let gfx = Rc::new(Gfx::new()?);
        let toolbar = Toolbar::new(hinst, gfx.clone())?;
        let board = Board::new(hinst, gfx.clone())?;
        let ms = |a: Instant, b: Instant| (b - a).as_secs_f64() * 1000.0;
        let t_end = Instant::now();
        eprintln!(
            "[overlay] built: capture {:.1} | screens {:.1} | ui {:.1} | total {:.1} ms",
            ms(t0, t_caps),
            ms(t_caps, t_screens),
            ms(t_screens, t_end),
            ms(t0, t_end)
        );
        let mut bounds = screens[0].cap.rect;
        for s in &screens {
            let r = s.cap.rect;
            bounds.left = bounds.left.min(r.left);
            bounds.top = bounds.top.min(r.top);
            bounds.right = bounds.right.max(r.right);
            bounds.bottom = bounds.bottom.max(r.bottom);
            eprintln!(
                "[overlay] screen {} at ({}, {}) {}x{}, dpi {}",
                s.cap.name,
                r.left,
                r.top,
                s.cap.width(),
                s.cap.height(),
                unsafe { GetDpiForWindow(s.hwnd) }
            );
        }
        Ok(Overlay {
            screens,
            layout,
            bounds,
            sel: Sel::None,
            visible: false,
            request: None,
            request_at: None,
            gfx,
            toolbar,
            board,
            phase: Phase::Idle,
            original: None,
            translated: None,
            to_save: None,
            to_pin: None,
            pending_surrogate: None,
            active_screen: 0,
            precompute_hint: None,
            last_hint_at: None,
            active_translate_id: 0,
        })
    }

    pub fn screen_count(&self) -> usize {
        self.screens.len()
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 读回本次弹出时鼠标所在屏幕的整屏画面，供后台提前检测文字。
    pub fn read_active_screen(&self) -> Option<(RECT, u32, Image)> {
        if !self.visible {
            return None;
        }
        let s = self.screens.get(self.active_screen)?;
        let local = RECT {
            left: 0,
            top: 0,
            right: s.cap.width() as i32,
            bottom: s.cap.height() as i32,
        };
        let image = s.cap.read_region(local).ok()?;
        let dpi = unsafe { GetDpiForWindow(s.hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        Some((s.cap.rect, dpi, image))
    }

    pub fn gfx(&self) -> Rc<Gfx> {
        self.gfx.clone()
    }

    pub fn take_precompute_hint(&mut self) -> Option<RECT> {
        self.precompute_hint.take()
    }

    /// 抓下每块屏幕并显示遮罩。遮罩已经显示时什么也不做。
    /// 返回错误说明显示设置变了或设备出了问题，调用方应丢掉整个 Overlay 重建（已经显示的窗口随之销毁）。
    pub fn show(&mut self) -> Result<()> {
        if self.visible {
            return Ok(());
        }
        // 钩子截获按键到主线程开始处理的时间（只有钩子方式才有）
        let key_age = crate::hotkey::take_press_age_ms();
        let t0 = Instant::now();
        if capture::monitor_rects() != self.layout {
            return Err(Error::new(E_CHANGED_STATE, "显示器布局变了"));
        }
        // 先把每块屏幕都抓下来，再显示任何窗口：抢到前台后，原来的前台程序会收起菜单、
        // 重画标题栏，晚抓的屏幕就不是按键那一刻的样子了
        for s in &mut self.screens {
            // 抓不到就不弹：显示上一次的旧画面会误导用户
            s.cap.grab(0)?;
            // 刚唤醒、预热时还没等到桌面画面：再等几帧。等不到也不弹，免得显示一屏黑
            let mut tries = 0;
            while s.cap.frame.is_none() && tries < 5 {
                s.cap.grab(20)?;
                tries += 1;
            }
            if s.cap.frame.is_none() {
                return Err(Error::new(DXGI_ERROR_WAIT_TIMEOUT, "还没抓到桌面画面"));
            }
        }
        let t1 = Instant::now();
        self.sel = Sel::None;
        // 鼠标所在的屏幕最先显示并拿前台，用户最先看的是它
        let first = self.screen_at_cursor();
        self.active_screen = first;
        self.precompute_hint = None;
        self.last_hint_at = None;
        let s = &mut self.screens[first];
        s.update_border();
        // 先在隐藏状态下画好，显示出来的第一帧就是新画面
        s.draw(None, DXGI_PRESENT(0))?;
        let t2 = Instant::now();
        // 不让 ShowWindow 顺带激活（后台进程激活会失败），前台交给 take_focus。
        // 和 SW_SHOW 交替实测，画面出现的时间没有差别，但这一步只要约 3ms
        unsafe {
            let _ = ShowWindow(s.hwnd, SW_SHOWNA);
        }
        let t3 = Instant::now();
        let focus = unsafe { take_focus(s.hwnd) };
        let t4 = Instant::now();
        for (i, s) in self.screens.iter_mut().enumerate() {
            if i != first {
                s.update_border();
                s.draw(None, DXGI_PRESENT(0))?;
                unsafe {
                    let _ = ShowWindow(s.hwnd, SW_SHOWNA);
                }
            }
        }
        let t5 = Instant::now();
        // 以防隐藏时画的那帧没被采用，再补一帧。实测那帧通常还排在队列里（说明会被用上），
        // 这时不等它，免得卡住主线程十几毫秒、拖慢紧接着的鼠标拖动
        for s in &mut self.screens {
            let _ = s.draw(None, DXGI_PRESENT_DO_NOT_WAIT);
        }
        let t6 = Instant::now();
        self.visible = true;
        let ms = |a: Instant, b: Instant| (b - a).as_secs_f64() * 1000.0;
        eprintln!(
            "[overlay] shown: key->main {} | grab {:.2} | draw {:.2} | show {:.2} | focus {:.2} ({focus}) | others {:.2} | redraw {:.2} | total {:.2} ms",
            key_age.map_or_else(|| "-".to_string(), |v| format!("{v:.2}")),
            ms(t0, t1),
            ms(t1, t2),
            ms(t2, t3),
            ms(t3, t4),
            ms(t4, t5),
            ms(t5, t6),
            ms(t0, t6)
        );
        Ok(())
    }

    pub fn hide(&mut self) {
        self.toolbar.hide();
        self.board.hide();
        self.phase = Phase::Idle;
        self.original = None;
        self.translated = None;
        self.pending_surrogate = None;
        self.precompute_hint = None;
        self.last_hint_at = None;
        self.active_translate_id = 0;
        if !self.visible {
            self.sel = Sel::None;
            return;
        }
        unsafe {
            let _ = ReleaseCapture();
            // 前台的那个最后收：先收它的话，系统会把前台交给别的屏幕上还开着的遮罩，
            // 而不是用户原来在用的程序
            let fg = GetForegroundWindow();
            for s in self.screens.iter().filter(|s| s.hwnd != fg) {
                let _ = ShowWindow(s.hwnd, SW_HIDE);
            }
            for s in self.screens.iter().filter(|s| s.hwnd == fg) {
                let _ = ShowWindow(s.hwnd, SW_HIDE);
            }
        }
        self.visible = false;
        self.sel = Sel::None;
    }

    /// 处理遮罩窗口的消息；返回 None 表示交给 DefWindowProc。
    pub fn handle(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        let origin = self.screens.iter().find(|s| s.hwnd == hwnd)?.cap.rect;
        // 鼠标坐标是相对这个窗口的，换成虚拟桌面坐标。拖动时鼠标被这个窗口捕获，
        // 移到别的屏幕上也照样发给它，坐标会超出窗口范围，换算方法不变
        let pt = (
            (lparam.0 & 0xFFFF) as i16 as i32 + origin.left,
            ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 + origin.top,
        );
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                // 译文已经盖在选区上：选区锁定，点哪里都不开始新的框选。
                // 选区上的双击由画布收到，这里是选区外面。
                if self.board.is_visible() {
                    return Some(LRESULT(0));
                }
                // 双击选区内部 = 复制；其他位置的双击当成一次新的按下
                if msg == WM_LBUTTONDBLCLK
                    && let Sel::Done(r) = self.sel
                    && contains(r, pt)
                {
                    self.copy_image();
                    return Some(LRESULT(0));
                }
                self.drop_translation();
                self.toolbar.hide();
                self.sel = Sel::Dragging {
                    anchor: pt,
                    cur: pt,
                };
                unsafe {
                    SetCapture(hwnd);
                }
                self.render();
            }
            WM_MOUSEMOVE => {
                if let Sel::Dragging { anchor, .. } = self.sel {
                    self.sel = Sel::Dragging { anchor, cur: pt };
                    self.render();
                    if let Some(r) = self.sel_rect()
                        && r.right - r.left >= 16
                        && r.bottom - r.top >= 16
                        && self
                            .last_hint_at
                            .is_none_or(|t| t.elapsed().as_millis() >= 60)
                    {
                        self.precompute_hint = Some(r);
                        self.last_hint_at = Some(Instant::now());
                    }
                }
            }
            WM_LBUTTONUP => {
                if let Sel::Dragging { .. } = self.sel {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    self.sel = match self.sel_rect() {
                        Some(r) if r.right - r.left >= MIN_SIZE && r.bottom - r.top >= MIN_SIZE => {
                            Sel::Done(r)
                        }
                        _ => Sel::None,
                    };
                    self.render();
                    if let Sel::Done(r) = self.sel {
                        self.precompute_hint = Some(r);
                        self.last_hint_at = Some(Instant::now());
                        self.show_toolbar(r);
                    }
                }
            }
            WM_RBUTTONUP => {
                // 已经翻译过：右键不清选区，也不收起。
                if self.board.is_visible() {
                    return Some(LRESULT(0));
                }
                if self.sel == Sel::None {
                    self.hide();
                } else {
                    self.drop_translation();
                    self.toolbar.hide();
                    self.sel = Sel::None;
                    self.render();
                }
            }
            WM_KEYDOWN => self.on_key(wparam, lparam),
            WM_KEYUP => {
                if VIRTUAL_KEY(wparam.0 as u16) == VK_SHIFT {
                    self.board.refresh_draft();
                }
            }
            WM_CHAR => {
                if self.board.is_editing() {
                    let unit = wparam.0 as u16;
                    if let Some(ch) = decode_utf16_unit(&mut self.pending_surrogate, unit) {
                        match ch {
                            '\r' => self.board.insert_char('\n'),
                            '\u{8}' => self.board.backspace(),
                            ch if !ch.is_control() => self.board.insert_char(ch),
                            _ => {}
                        }
                        place_ime(hwnd, self.board.ime_point(hwnd));
                        self.toolbar.set_can_undo(self.board.can_undo());
                    }
                } else {
                    self.pending_surrogate = None;
                }
            }
            WM_IME_STARTCOMPOSITION => {
                if self.board.is_editing() {
                    place_ime(hwnd, self.board.ime_point(hwnd));
                } else {
                    return None;
                }
            }
            WM_IME_COMPOSITION => {
                if self.board.is_editing() {
                    place_ime(hwnd, self.board.ime_point(hwnd));
                }
                return None;
            }
            WM_ERASEBKGND => return Some(LRESULT(1)),
            // 不按系统建议改窗口大小：遮罩始终和屏幕一样大，边框宽度在弹出时按新 DPI 算
            WM_DPICHANGED => {}
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// 按钮栏的点击。选区还没定下来时什么也不做。
    pub fn command(&mut self, cmd: ToolbarCmd) {
        if !matches!(self.sel, Sel::Done(_)) {
            return;
        }
        match cmd {
            ToolbarCmd::Translate => self.translate(),
            ToolbarCmd::Copy => self.copy_image(),
            ToolbarCmd::CopyText => self.copy_text(),
            ToolbarCmd::Save => self.begin_save(),
            ToolbarCmd::Pin => self.begin_pin(),
            ToolbarCmd::Close => self.hide(),
            ToolbarCmd::Tool(_) => self.apply_tool(),
            ToolbarCmd::Undo => {
                self.board.undo();
                self.toolbar.set_can_undo(self.board.can_undo());
            }
            ToolbarCmd::Width(_) | ToolbarCmd::Color(_) => {
                self.board.set_style(
                    self.toolbar.color(),
                    self.toolbar.width_level(),
                    self.sel_scale(),
                );
            }
        }
    }

    /// 画布上的鼠标、光标和文字光标闪烁。返回 true 表示已经设置了光标。
    pub(crate) fn on_board_msg(
        &mut self,
        hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> bool {
        if !self.board.is_hwnd(hwnd) {
            return false;
        }
        if msg == WM_SETCURSOR {
            return self.board.apply_cursor();
        }
        match msg {
            WM_TIMER => self.board.blink(),
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_CAPTURECHANGED => {
                if msg == WM_LBUTTONDOWN {
                    self.pending_surrogate = None;
                }
                self.board.handle_mouse(msg, lparam);
            }
            _ => return false,
        }
        self.toolbar.set_can_undo(self.board.can_undo());
        false
    }

    /// 没选绘图工具时，画布上的双击才复制。
    pub(crate) fn board_plain_double_click(&self, hwnd: HWND) -> bool {
        self.board.is_hwnd(hwnd) && self.board.tool().is_none()
    }

    fn on_key(&mut self, wparam: WPARAM, lparam: LPARAM) {
        let vk = VIRTUAL_KEY(wparam.0 as u16);
        let ctrl = key_down(VK_CONTROL);
        if self.board.is_editing() {
            match vk {
                VK_ESCAPE => {
                    self.pending_surrogate = None;
                    self.board.cancel_text();
                }
                VK_RETURN if ctrl => {
                    self.pending_surrogate = None;
                    self.board.commit_text();
                }
                VK_Z if ctrl => {
                    self.pending_surrogate = None;
                    self.board.undo();
                }
                _ => {}
            }
            self.toolbar.set_can_undo(self.board.can_undo());
            return;
        }
        if key_repeat(lparam) {
            return;
        }
        if vk == VK_SHIFT {
            self.board.refresh_draft();
            return;
        }
        let alt = key_down(VK_MENU);
        if !ctrl
            && !alt
            && let Some(tool) = tool_key(vk)
        {
            self.toolbar.toggle_tool(tool);
            self.apply_tool();
            return;
        }
        if ctrl && vk == VK_Z {
            self.board.undo();
            self.toolbar.set_can_undo(self.board.can_undo());
            return;
        }
        let shift = key_down(VK_SHIFT);
        match vk {
            VK_ESCAPE => self.hide(),
            VK_RETURN => self.copy_image(),
            VK_T if !ctrl => {
                if matches!(self.phase, Phase::Idle | Phase::Failed) {
                    self.translate();
                }
            }
            VK_C if ctrl && shift => self.copy_text(),
            VK_C if ctrl => self.copy_image(),
            VK_S if ctrl => self.begin_save(),
            VK_P if ctrl => self.begin_pin(),
            _ => {}
        }
    }

    /// 按钮栏上的工具和快捷键都走到这里。选中时把画布打开并锁住选区。
    fn apply_tool(&mut self) {
        let tool = self.toolbar.tool();
        let color = self.toolbar.color();
        let level = self.toolbar.width_level();
        let scale = self.sel_scale();
        self.board.set_tool(tool, color, level, scale);
        if tool.is_some() {
            self.ensure_board();
        } else if self.translated.is_none() && !self.board.has_shapes() {
            self.board.hide();
        }
        self.toolbar.set_can_undo(self.board.can_undo());
        if self.board.is_visible() {
            self.toolbar.raise();
        }
    }

    fn ensure_board(&mut self) {
        if self.board.is_visible() {
            return;
        }
        let Sel::Done(rect) = self.sel else {
            return;
        };
        let image = match self.image_for_board(rect) {
            Ok(image) => image,
            Err(e) => {
                eprintln!("[overlay] board image failed: {e}");
                return;
            }
        };
        self.board.show(rect, image);
        self.toolbar.raise();
    }

    fn image_for_board(&self, rect: RECT) -> Result<Image> {
        match self.phase {
            Phase::Done { original: true } => {
                if let Some(orig) = &self.original {
                    return Ok(dup_image(orig));
                }
            }
            Phase::Done { original: false } => {
                if let Some((image, _)) = &self.translated {
                    return Ok(dup_image(image));
                }
            }
            _ => {}
        }
        if let Some(orig) = &self.original {
            return Ok(dup_image(orig));
        }
        self.read(rect)
    }

    fn sel_scale(&self) -> f32 {
        let Sel::Done(rect) = self.sel else {
            return 1.0;
        };
        let dpi = self.dpi_for(rect);
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    /// 画布上的双击，和回车一样：复制当前画面然后收起。
    pub(crate) fn on_board_copy(&mut self) {
        self.copy_image();
    }

    pub(crate) fn paint_board(&mut self, hwnd: HWND) -> bool {
        self.board.paint(hwnd)
    }

    /// 主窗口分配好请求 id 之后调用。id 对不上的结果会被丢掉。
    pub fn set_pending(&mut self, id: u64) {
        if matches!(self.phase, Phase::Busy(_)) {
            self.phase = Phase::Busy(id);
            self.active_translate_id = id;
        }
    }

    /// 工作线程的结果。遮罩还在、并且正在等这个 id 时才更新画面。
    pub fn on_outcome(&mut self, outcome: Outcome) -> bool {
        if !self.visible {
            return false;
        }
        if outcome.is_upgrade {
            if self.active_translate_id == 0 || outcome.id != self.active_translate_id {
                return false;
            }
            let Phase::Done { original } = self.phase else {
                return false;
            };
            let Some(image) = outcome.image else {
                return false;
            };
            let text = joined_text(&outcome.paragraphs);
            if !original {
                self.board.set_base(dup_image(&image));
            }
            self.translated = Some((image, text));
            return true;
        }
        let Phase::Busy(id) = self.phase else {
            return false;
        };
        if id == 0 || outcome.id != id {
            return false;
        }
        let Sel::Done(sel) = self.sel else {
            return false;
        };
        if let Some(image) = outcome.image {
            let text = joined_text(&outcome.paragraphs);
            self.board.show(sel, dup_image(&image));
            self.translated = Some((image, text));
            self.phase = Phase::Done { original: false };
            self.toolbar
                .set_translate(TranslateState::Done { original: false });
            self.toolbar.raise();
            true
        } else {
            let notice = outcome.notice.unwrap_or_else(|| "翻译失败".to_string());
            self.phase = Phase::Failed;
            self.toolbar.set_translate(TranslateState::Failed(notice));
            true
        }
    }

    pub fn take_save(&mut self) -> Option<Image> {
        self.to_save.take()
    }

    pub fn take_pin(&mut self) -> Option<(RECT, Image)> {
        self.to_pin.take()
    }

    /// 复制当前画面（画布开着就用合成图，否则读回选区）到剪贴板，然后收起。
    fn copy_image(&mut self) {
        let Sel::Done(r) = self.sel else { return };
        let t = Instant::now();
        let image = if self.board.is_visible() {
            self.board.compose()
        } else {
            self.read(r)
        };
        let image = match image {
            Ok(image) => image,
            Err(e) => {
                eprintln!("[overlay] copy read failed: {e}");
                return;
            }
        };
        match crate::clipboard::copy_image(self.screens[0].hwnd, &image) {
            Ok(()) => {
                eprintln!(
                    "[overlay] copied {}x{} in {:.1}ms",
                    image.width,
                    image.height,
                    t.elapsed().as_secs_f64() * 1000.0
                );
                self.hide();
            }
            Err(e) => eprintln!("[overlay] copy failed: {e}"),
        }
    }

    /// 译文文字进剪贴板，然后收起。还没有译文时什么也不做。
    fn copy_text(&mut self) {
        let Some((_, text)) = &self.translated else {
            return;
        };
        let text = text.clone();
        match crate::clipboard::copy_text(self.screens[0].hwnd, &text) {
            Ok(()) => self.hide(),
            Err(e) => eprintln!("[overlay] copy text failed: {e}"),
        }
    }

    /// 合成图放进待保存槽，收起遮罩。对话框由主窗口在消息外面弹。
    fn begin_save(&mut self) {
        let Sel::Done(r) = self.sel else { return };
        let image = if self.board.is_visible() {
            self.board.compose()
        } else {
            self.read(r)
        };
        match image {
            Ok(image) => {
                self.to_save = Some(image);
                self.hide();
            }
            Err(e) => eprintln!("[overlay] save read failed: {e}"),
        }
    }

    /// 合成图放进待钉住槽，收起遮罩，由主窗口打开贴图窗口。
    fn begin_pin(&mut self) {
        let Sel::Done(r) = self.sel else { return };
        let image = if self.board.is_visible() {
            self.board.compose()
        } else {
            self.read(r)
        };
        match image {
            Ok(image) => {
                self.to_pin = Some((r, image));
                self.hide();
            }
            Err(e) => eprintln!("[overlay] pin read failed: {e}"),
        }
    }

    /// 选区已确定、并且空闲或上次失败时：不收起遮罩，读回选区交给主窗口。
    /// 已经有译文时，这个按钮改成切换原文和译文。
    fn translate(&mut self) {
        match self.phase {
            Phase::Done { .. } => {
                self.toggle_original();
                return;
            }
            Phase::Busy(_) => return,
            Phase::Idle | Phase::Failed => {}
        }
        let Sel::Done(r) = self.sel else {
            return;
        };
        let started = Instant::now();
        match self.read(r) {
            Ok(image) => {
                let dpi = self.dpi_for(r);
                self.original = Some(dup_image(&image));
                self.request = Some(TranslateRequest {
                    rect: r,
                    image,
                    dpi,
                });
                self.request_at = Some(started);
                self.phase = Phase::Busy(0);
                self.toolbar.set_translate(TranslateState::Busy);
            }
            Err(e) => {
                self.request_at = None;
                eprintln!("[overlay] translate read failed: {e}");
            }
        }
    }

    fn toggle_original(&mut self) {
        let Phase::Done { original } = self.phase else {
            return;
        };
        let Some((translated, _)) = &self.translated else {
            return;
        };
        let Some(orig) = &self.original else {
            return;
        };
        let show_original = !original;
        let image = if show_original {
            dup_image(orig)
        } else {
            dup_image(translated)
        };
        self.board.set_base(image);
        self.phase = Phase::Done {
            original: show_original,
        };
        self.toolbar.set_translate(TranslateState::Done {
            original: show_original,
        });
    }

    /// 重新框选时丢掉进行中的翻译，迟到的结果对不上 id 就不再画。
    fn drop_translation(&mut self) {
        if matches!(self.phase, Phase::Idle) && self.translated.is_none() {
            return;
        }
        self.phase = Phase::Idle;
        self.original = None;
        self.translated = None;
        self.active_translate_id = 0;
        self.pending_surrogate = None;
        self.board.hide();
    }

    fn dpi_for(&self, sel: RECT) -> u32 {
        let rects: Vec<RECT> = self.screens.iter().map(|s| s.cap.rect).collect();
        let Some(index) = screen_for_corner(&rects, sel) else {
            return 96;
        };
        let dpi = unsafe { GetDpiForWindow(self.screens[index].hwnd) };
        if dpi == 0 { 96 } else { dpi }
    }

    pub fn take_request(&mut self) -> Option<TranslateRequest> {
        self.request.take()
    }

    pub(crate) fn take_request_at(&mut self) -> Option<Instant> {
        self.request_at.take()
    }

    /// 读回选区（虚拟桌面坐标）的像素。跨了几块屏幕就分别读出来再拼，不在任何屏幕上的部分是黑色。
    fn read(&self, r: RECT) -> Result<Image> {
        let parts: Vec<(&Screen, RECT)> = self
            .screens
            .iter()
            .filter_map(|s| intersect(r, s.cap.rect).map(|p| (s, p)))
            .collect();
        let read = |s: &Screen, p: RECT| {
            s.cap
                .read_region(offset(p, -s.cap.rect.left, -s.cap.rect.top))
        };
        // 整个选区都在一块屏幕上（最常见）：直接用读回来的图，不再拼
        if let &[(s, p)] = parts.as_slice()
            && p == r
        {
            return read(s, p);
        }
        let mut img = Image::black((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        for &(s, p) in &parts {
            img.paste(&read(s, p)?, p.left - r.left, p.top - r.top);
        }
        Ok(img)
    }

    /// 当前选区（虚拟桌面坐标，右、下不含），已裁到所有屏幕的外接矩形内。
    fn sel_rect(&self) -> Option<RECT> {
        match self.sel {
            Sel::None => None,
            Sel::Done(r) => Some(r),
            Sel::Dragging {
                anchor: (ax, ay),
                cur: (cx, cy),
            } => {
                let b = self.bounds;
                Some(RECT {
                    left: ax.min(cx).clamp(b.left, b.right),
                    top: ay.min(cy).clamp(b.top, b.bottom),
                    right: (ax.max(cx) + 1).clamp(b.left, b.right),
                    bottom: (ay.max(cy) + 1).clamp(b.top, b.bottom),
                })
            }
        }
    }

    /// 选区变了以后重画。只画选区（连边框）碰到过或正碰到的屏幕，在一块屏幕里拖动时别的屏幕不动。
    fn render(&mut self) {
        let sel = self.sel_rect();
        for s in &mut self.screens {
            let local = s.local_sel(sel);
            if local != s.drawn
                && let Err(e) = s.draw(local, DXGI_PRESENT(0))
            {
                eprintln!("[overlay] draw failed on {}: {e}", s.cap.name);
            }
        }
    }

    /// 选区变成 Done 之后，把按钮栏摆到右下角所在的那块屏幕旁边。
    fn show_toolbar(&mut self, sel: RECT) {
        let rects: Vec<RECT> = self.screens.iter().map(|s| s.cap.rect).collect();
        let Some(index) = screen_for_corner(&rects, sel) else {
            self.toolbar.hide();
            return;
        };
        let screen = self.screens[index].cap.rect;
        let dpi = unsafe { GetDpiForWindow(self.screens[index].hwnd) };
        self.toolbar.set_translate(TranslateState::Idle);
        self.toolbar.show(sel, screen, dpi);
    }

    fn screen_at_cursor(&self) -> usize {
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return 0;
        }
        self.screens
            .iter()
            .position(|s| contains(s.cap.rect, (pt.x, pt.y)))
            .unwrap_or(0)
    }
}

impl Screen {
    unsafe fn new(hinst: HINSTANCE, cap: Capture, shaders: &Shaders) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                // NOREDIRECTIONBITMAP：内容全由交换链提供，省掉一张屏幕大小的 GDI 重定向位图
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                CLASS,
                w!("TransLay"),
                WS_POPUP,
                cap.rect.left,
                cap.rect.top,
                cap.width() as i32,
                cap.height() as i32,
                None,
                None,
                Some(hinst),
                None,
            )?;
            Self::build(hwnd, cap, shaders).inspect_err(|_| {
                let _ = DestroyWindow(hwnd);
            })
        }
    }

    unsafe fn build(hwnd: HWND, cap: Capture, shaders: &Shaders) -> Result<Self> {
        unsafe {
            // 进程是每显示器 DPI 感知（第 2 版），窗口坐标就是物理像素，不该被系统缩放；万一不是，日志里能看到
            let mut rc = RECT::default();
            GetWindowRect(hwnd, &mut rc)?;
            if rc != cap.rect {
                eprintln!(
                    "[overlay] window for {} is at ({}, {})-({}, {}), expected ({}, {})-({}, {})",
                    cap.name,
                    rc.left,
                    rc.top,
                    rc.right,
                    rc.bottom,
                    cap.rect.left,
                    cap.rect.top,
                    cap.rect.right,
                    cap.rect.bottom
                );
            }
            let dxgi_device: IDXGIDevice1 = cap.device.cast()?;
            // 拖动框选时每次鼠标移动都会重画，只排一帧，减少跟手延迟
            dxgi_device.SetMaximumFrameLatency(1)?;
            let factory: IDXGIFactory2 = dxgi_device.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: cap.width(),
                Height: cap.height(),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let swap = factory.CreateSwapChainForHwnd(&cap.device, hwnd, &desc, None, None)?;
            factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
            let back: ID3D11Texture2D = swap.GetBuffer(0)?;
            let mut rtv = None;
            cap.device
                .CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            let mut vs = None;
            cap.device
                .CreateVertexShader(&shaders.vs, None, Some(&mut vs))?;
            let mut ps = None;
            cap.device
                .CreatePixelShader(&shaders.ps, None, Some(&mut ps))?;
            let bd = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut params = None;
            cap.device.CreateBuffer(&bd, None, Some(&mut params))?;

            let missing = || Error::from(E_POINTER);
            let mut s = Screen {
                hwnd,
                cap,
                swap,
                rtv: rtv.ok_or_else(missing)?,
                vs: vs.ok_or_else(missing)?,
                ps: ps.ok_or_else(missing)?,
                params: params.ok_or_else(missing)?,
                srv: None,
                border: 1.0,
                drawn: None,
            };
            s.update_border();

            // 预热：隐藏状态下抓一帧画一次，第一次真正弹出时就不用等驱动和着色器初始化
            for _ in 0..20 {
                match s.cap.grab(100) {
                    Ok(_) if s.cap.frame.is_some() => break,
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("[overlay] warm-up grab failed on {}: {e}", s.cap.name);
                        break;
                    }
                }
            }
            let _ = s.draw(None, DXGI_PRESENT(0));
            Ok(s)
        }
    }

    /// 边框宽度跟着屏幕缩放走：100% 时 1 像素，200% 时 2 像素。
    fn update_border(&mut self) {
        self.border = (unsafe { GetDpiForWindow(self.hwnd) } as f32 / 96.0)
            .round()
            .max(1.0);
    }

    /// 选区（虚拟桌面坐标）换成本屏幕坐标；选区连边框都碰不到这块屏幕时为 None。
    fn local_sel(&self, sel: Option<RECT>) -> Option<RECT> {
        let r = offset(sel?, -self.cap.rect.left, -self.cap.rect.top);
        let b = self.border as i32;
        let (w, h) = (self.cap.width() as i32, self.cap.height() as i32);
        (r.left - b < w && r.right + b > 0 && r.top - b < h && r.bottom + b > 0).then_some(r)
    }

    /// 画一帧并 Present。交换链只排一帧（SetMaximumFrameLatency(1)），上一帧还没上屏时
    /// 普通 Present 会等它；传 DXGI_PRESENT_DO_NOT_WAIT 则直接放弃这一帧。
    fn draw(&mut self, sel: Option<RECT>, present: DXGI_PRESENT) -> Result<()> {
        let frame = self.cap.frame.clone().ok_or_else(|| Error::from(E_FAIL))?;
        unsafe {
            if self.srv.as_ref().is_none_or(|(t, _)| *t != frame) {
                self.srv = None;
                let mut v = None;
                self.cap
                    .device
                    .CreateShaderResourceView(&frame, None, Some(&mut v))?;
                self.srv = v.map(|v| (frame.clone(), v));
            }
            let (_, srv) = self.srv.as_ref().ok_or_else(|| Error::from(E_POINTER))?;
            let r = sel.unwrap_or_default();
            let t = self.cap.texel_transform();
            let p = Params {
                sel: [r.left as f32, r.top as f32, r.right as f32, r.bottom as f32],
                style: [DIM, self.border, 0.0, 0.0],
                tx: [t[0], t[1], t[2], 0],
                ty: [t[3], t[4], t[5], 0],
            };
            let ctx = &self.cap.context;
            ctx.UpdateSubresource(&self.params, 0, None, &p as *const Params as *const _, 0, 0);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.cap.width() as f32,
                Height: self.cap.height() as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[vp]));
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.params.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            ctx.Draw(3, 0);
            self.drawn = sel;
            let hr = self.swap.Present(0, present);
            if hr == DXGI_ERROR_WAS_STILL_DRAWING {
                // DO_NOT_WAIT 时队列满了：这一帧放弃，屏幕上的那帧内容一样
                return Ok(());
            }
            hr.ok()
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// 把遮罩设为前台窗口，Esc、回车才能收到。
/// 返回用了哪种办法，写进日志。
pub(crate) unsafe fn take_focus(hwnd: HWND) -> &'static str {
    unsafe {
        let is_fg = || GetForegroundWindow() == hwnd;
        if SetForegroundWindow(hwnd).as_bool() && is_fg() {
            return "direct";
        }
        // 系统只允许"最后一次输入来自本进程"的程序抢前台。热键来自低级钩子时本进程不满足，
        // 自己补发一个无效按键（和钩子里防开始菜单的是同一个）再试
        crate::hotkey::send_noop_key();
        if SetForegroundWindow(hwnd).as_bool() && is_fg() {
            return "noop-input";
        }
        // 最后的办法：临时挂到前台线程的输入队列上。对方线程卡死时可能连带我们，所以只作后备
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let attached = fg_tid != 0 && fg_tid != me && AttachThreadInput(me, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(me, fg_tid, false);
        }
        if is_fg() { "attach" } else { "FAILED" }
    }
}

fn dup_image(img: &Image) -> Image {
    Image {
        width: img.width,
        height: img.height,
        data: img.data.clone(),
    }
}

/// 每段有译文用译文，否则原文，段与段之间换一行。
fn joined_text(paragraphs: &[Paragraph]) -> String {
    paragraphs
        .iter()
        .map(|p| p.target.as_deref().unwrap_or(p.source.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

const VK_Z: VIRTUAL_KEY = VIRTUAL_KEY(b'Z' as u16);

fn tool_key(vk: VIRTUAL_KEY) -> Option<Tool> {
    Some(match vk.0 {
        0x52 => Tool::Rect,
        0x45 => Tool::Ellipse,
        0x41 => Tool::Arrow,
        0x50 => Tool::Pen,
        0x4D => Tool::Mosaic,
        0x58 => Tool::Text,
        _ => return None,
    })
}

fn decode_utf16_unit(pending: &mut Option<u16>, unit: u16) -> Option<char> {
    if (0xD800..=0xDBFF).contains(&unit) {
        *pending = Some(unit);
        None
    } else if (0xDC00..=0xDFFF).contains(&unit) {
        let hi = pending.take()?;
        let code = 0x10000 + (u32::from(hi - 0xD800) << 10) + u32::from(unit - 0xDC00);
        char::from_u32(code)
    } else {
        *pending = None;
        char::from_u32(u32::from(unit))
    }
}

fn place_ime(hwnd: HWND, pt: Option<POINT>) {
    let Some(pt) = pt else {
        return;
    };
    unsafe {
        let himc = ImmGetContext(hwnd);
        if himc.0.is_null() {
            return;
        }
        let form = COMPOSITIONFORM {
            dwStyle: CFS_POINT,
            ptCurrentPos: pt,
            rcArea: RECT::default(),
        };
        let _ = ImmSetCompositionWindow(himc, &form);
        let cand = CANDIDATEFORM {
            dwIndex: 0,
            dwStyle: CFS_CANDIDATEPOS,
            ptCurrentPos: pt,
            rcArea: RECT::default(),
        };
        let _ = ImmSetCandidateWindow(himc, &cand);
        let _ = ImmReleaseContext(hwnd, himc);
    }
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(vk.0)) < 0 }
}

fn key_repeat(lparam: LPARAM) -> bool {
    lparam.0 & (1 << 30) != 0
}

fn contains(r: RECT, (x, y): (i32, i32)) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn offset(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

/// 选区右下角 `(right - 1, bottom - 1)` 落在哪块屏幕上就用哪块。
/// 落在屏幕之间的空档里时，用和选区重叠面积最大的那块；面积相同留先找到的。
fn screen_for_corner(screens: &[RECT], sel: RECT) -> Option<usize> {
    let corner = (sel.right - 1, sel.bottom - 1);
    if let Some(i) = screens.iter().position(|r| contains(*r, corner)) {
        return Some(i);
    }
    let mut best: Option<(usize, i64)> = None;
    for (i, screen) in screens.iter().enumerate() {
        let Some(r) = intersect(sel, *screen) else {
            continue;
        };
        let area =
            (i64::from(r.right) - i64::from(r.left)) * (i64::from(r.bottom) - i64::from(r.top));
        if best.is_none_or(|(_, a)| area > a) {
            best = Some((i, area));
        }
    }
    best.map(|(i, _)| i)
}

fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let r = D3DCompile(
            SHADER.as_ptr() as *const _,
            SHADER.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        let bytes = |b: &ID3DBlob| {
            std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())
                .to_vec()
        };
        if let Err(e) = r {
            let detail = errors
                .as_ref()
                .map(|b| String::from_utf8_lossy(&bytes(b)).into_owned());
            return Err(Error::new(e.code(), detail.unwrap_or_default()));
        }
        code.as_ref()
            .map(bytes)
            .ok_or_else(|| Error::from(E_POINTER))
    }
}

unsafe fn register_class(hinst: HINSTANCE) -> Result<()> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(overlay_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_CROSS)?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        // 显示器变化时会重建遮罩，类已经注册过不算错
        if RegisterClassExW(&wc) == 0 {
            let e = Error::from_thread();
            if e.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(e);
            }
        }
        Ok(())
    }
}

unsafe extern "system" fn overlay_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let r = crate::app::with_app(|app| app.on_overlay(hwnd, msg, wparam, lparam));
    match r {
        Some(Some(r)) => r,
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
    fn intersect_rects() {
        // 选区跨过两块屏幕的分界
        let sel = rc(3000, 100, 3500, 300);
        assert_eq!(
            intersect(sel, rc(0, 0, 3200, 2000)),
            Some(rc(3000, 100, 3200, 300))
        );
        assert_eq!(
            intersect(sel, rc(3200, 0, 5760, 1440)),
            Some(rc(3200, 100, 3500, 300))
        );
        // 只挨着边、没有重叠
        assert_eq!(intersect(rc(0, 0, 10, 10), rc(10, 0, 20, 10)), None);
    }

    #[test]
    fn toolbar_screen_follows_bottom_right() {
        let screens = [rc(0, 0, 1920, 1080), rc(1920, 0, 4480, 1440)];
        // 大部分面积在第一块，右下角在第二块。
        assert_eq!(
            screen_for_corner(&screens, rc(1800, 100, 2000, 400)),
            Some(1)
        );
        // 右下角刚好是第一块屏幕的最后一个像素。
        assert_eq!(screen_for_corner(&screens, rc(90, 10, 1920, 50)), Some(0));
        assert_eq!(screen_for_corner(&screens, rc(90, 10, 1921, 50)), Some(1));
    }

    #[test]
    fn toolbar_screen_uses_largest_overlap() {
        // 右下角落在较矮的那块屏幕下方的空档里。
        let screens = [rc(0, 0, 100, 100), rc(100, 0, 250, 80)];
        assert_eq!(screen_for_corner(&screens, rc(50, 10, 200, 90)), Some(1));
        // 重叠面积相同，留先找到的。
        let tied = [rc(0, 0, 50, 80), rc(100, 0, 150, 80)];
        assert_eq!(screen_for_corner(&tied, rc(0, 0, 150, 200)), Some(0));
        assert_eq!(screen_for_corner(&screens, rc(400, 400, 500, 500)), None);
    }

    #[test]
    fn utf16_surrogate_pairs_decode_cleanly() {
        let mut pending = None;
        assert_eq!(decode_utf16_unit(&mut pending, b'A' as u16), Some('A'));
        assert_eq!(pending, None);
        assert_eq!(decode_utf16_unit(&mut pending, '中' as u16), Some('中'));
        // 😀 = U+1F600 -> 0xD83D 0xDE00
        assert_eq!(decode_utf16_unit(&mut pending, 0xD83D), None);
        assert_eq!(pending, Some(0xD83D));
        assert_eq!(decode_utf16_unit(&mut pending, 0xDE00), Some('😀'));
        assert_eq!(pending, None);
        // 孤立低代理应被忽略
        assert_eq!(decode_utf16_unit(&mut pending, 0xDE00), None);
        assert_eq!(pending, None);
        // 高代理后直接跟普通字符，清空残留代理并输出普通字符
        assert_eq!(decode_utf16_unit(&mut pending, 0xD83D), None);
        assert_eq!(decode_utf16_unit(&mut pending, b'x' as u16), Some('x'));
        assert_eq!(pending, None);
    }
}
