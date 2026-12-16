//! 截图遮罩：常驻的置顶窗口 + FLIP_DISCARD 交换链。
//!
//! 按热键时抓一帧桌面，用着色器画成变暗的画面再显示窗口；用户拖动鼠标框选，选区内保持原亮度并画边框。
//! 设备、交换链、着色器都在启动时建好，所以弹出时只需要抓一帧、画一次，本程序内约 7ms。
//! 按键到屏幕出现画面的时间（60Hz 屏实测中位数约 20ms）主要取决于 DWM 在哪次刷新合成，
//! 再压缩程序内的耗时也不会更早出现，见 docs/ARCHITECTURE.md 的"性能实测"。

use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Interface, PCSTR, PCWSTR, Result, s, w};

use crate::capture::Capture;

const CLASS: PCWSTR = w!("TransLay.Overlay");
/// 选区外画面的亮度系数，和原型一致。
const DIM: f32 = 0.57;
/// 拖出的选区宽高都不小于这个值（像素）才算数，否则当成误点。
const MIN_SIZE: i32 = 3;

const SHADER: &str = r#"
cbuffer Params : register(b0) {
    float4 sel;    // 选区 left, top, right, bottom（像素，右、下不含）；right <= left 表示没有选区
    float4 style;  // x: 选区外的亮度系数，y: 边框宽度（像素）
};
Texture2D shot : register(t0);

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

float4 ps(float4 pos : SV_Position) : SV_Target {
    float3 c = shot.Load(int3(int2(pos.xy), 0)).rgb;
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
}

#[derive(Clone, Copy, PartialEq)]
enum Sel {
    None,
    Dragging { anchor: (i32, i32), cur: (i32, i32) },
    Done(RECT),
}

pub struct Overlay {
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
    sel: Sel,
    visible: bool,
}

impl Overlay {
    pub fn new(hinst: HINSTANCE) -> Result<Self> {
        let cap = Capture::new()?;
        unsafe {
            register_class(hinst)?;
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
            Self::build(hwnd, cap).inspect_err(|_| {
                let _ = DestroyWindow(hwnd);
            })
        }
    }

    unsafe fn build(hwnd: HWND, cap: Capture) -> Result<Self> {
        unsafe {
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
            cap.device.CreateVertexShader(
                &compile(s!("vs"), s!("vs_4_0"))?,
                None,
                Some(&mut vs),
            )?;
            let mut ps = None;
            cap.device
                .CreatePixelShader(&compile(s!("ps"), s!("ps_4_0"))?, None, Some(&mut ps))?;
            let bd = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut params = None;
            cap.device.CreateBuffer(&bd, None, Some(&mut params))?;

            let missing = || Error::from(E_POINTER);
            let mut o = Overlay {
                hwnd,
                cap,
                swap,
                rtv: rtv.ok_or_else(missing)?,
                vs: vs.ok_or_else(missing)?,
                ps: ps.ok_or_else(missing)?,
                params: params.ok_or_else(missing)?,
                srv: None,
                border: (GetDpiForWindow(hwnd) as f32 / 96.0).round().max(1.0),
                sel: Sel::None,
                visible: false,
            };

            // 预热：隐藏状态下抓一帧画一次，第一次真正弹出时就不用等驱动和着色器初始化
            for _ in 0..20 {
                match o.cap.grab(100) {
                    Ok(_) if o.cap.frame.is_some() => break,
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("[overlay] warm-up grab failed: {e}");
                        break;
                    }
                }
            }
            o.render();
            Ok(o)
        }
    }

    /// 抓一帧桌面并显示遮罩。遮罩已经显示时什么也不做。
    pub fn show(&mut self) {
        if self.visible {
            return;
        }
        // 钩子截获按键到主线程开始处理的时间（只有钩子方式才有）
        let key_age = crate::hotkey::take_press_age_ms();
        let t0 = Instant::now();
        if let Err(e) = self.cap.grab(0) {
            // 抓不到就不弹：显示上一次的旧画面会误导用户
            eprintln!("[overlay] grab failed: {e}");
            return;
        }
        let t1 = Instant::now();
        self.sel = Sel::None;
        // 先在隐藏状态下画好，显示出来的第一帧就是新画面
        self.render();
        let t2 = Instant::now();
        // 不让 ShowWindow 顺带激活（后台进程激活会失败），前台交给 take_focus。
        // 和 SW_SHOW 交替实测，画面出现的时间没有差别，但这一步只要约 3ms
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNA);
        }
        let t3 = Instant::now();
        let focus = unsafe { self.take_focus() };
        let t4 = Instant::now();
        // 以防隐藏时画的那帧没被采用，再补一帧。实测那帧通常还排在队列里（说明会被用上），
        // 这时不等它，免得卡住主线程十几毫秒、拖慢紧接着的鼠标拖动
        self.draw(DXGI_PRESENT_DO_NOT_WAIT);
        let t5 = Instant::now();
        self.visible = true;
        let ms = |a: Instant, b: Instant| (b - a).as_secs_f64() * 1000.0;
        eprintln!(
            "[overlay] shown: key->main {} | grab {:.2} | draw {:.2} | show {:.2} | focus {:.2} ({focus}) | redraw {:.2} | total {:.2} ms",
            key_age.map_or_else(|| "-".to_string(), |v| format!("{v:.2}")),
            ms(t0, t1),
            ms(t1, t2),
            ms(t2, t3),
            ms(t3, t4),
            ms(t4, t5),
            ms(t0, t5)
        );
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        unsafe {
            let _ = ReleaseCapture();
            let _ = ShowWindow(self.hwnd, SW_HIDE);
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
        if hwnd != self.hwnd {
            return None;
        }
        let pt = (
            (lparam.0 & 0xFFFF) as i16 as i32,
            ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
        );
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                // 双击选区内部 = 确认；其他位置的双击当成一次新的按下
                if msg == WM_LBUTTONDBLCLK
                    && let Sel::Done(r) = self.sel
                    && pt.0 >= r.left
                    && pt.0 < r.right
                    && pt.1 >= r.top
                    && pt.1 < r.bottom
                {
                    self.confirm();
                    return Some(LRESULT(0));
                }
                self.sel = Sel::Dragging {
                    anchor: pt,
                    cur: pt,
                };
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.render();
            }
            WM_MOUSEMOVE => {
                if let Sel::Dragging { anchor, .. } = self.sel {
                    self.sel = Sel::Dragging { anchor, cur: pt };
                    self.render();
                }
            }
            WM_LBUTTONUP => {
                if let Sel::Dragging { .. } = self.sel {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let r = self.sel_rect();
                    let big_enough = r.right - r.left >= MIN_SIZE && r.bottom - r.top >= MIN_SIZE;
                    self.sel = if big_enough { Sel::Done(r) } else { Sel::None };
                    self.render();
                }
            }
            WM_RBUTTONUP => {
                if self.sel == Sel::None {
                    self.hide();
                } else {
                    self.sel = Sel::None;
                    self.render();
                }
            }
            WM_KEYDOWN => match VIRTUAL_KEY(wparam.0 as u16) {
                VK_ESCAPE => self.hide(),
                VK_RETURN => self.confirm(),
                _ => {}
            },
            WM_ERASEBKGND => return Some(LRESULT(1)),
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// 确认选区：收起遮罩，把选区图片复制到剪贴板。
    fn confirm(&mut self) {
        let Sel::Done(r) = self.sel else { return };
        // 先收起遮罩，读回像素和写剪贴板放到后面，用户感觉更快
        self.hide();
        let t = Instant::now();
        let result = self
            .cap
            .read_region(r)
            .and_then(|img| crate::clipboard::copy_image(self.hwnd, &img));
        match result {
            Ok(()) => eprintln!(
                "[overlay] copied {}x{} in {:.1}ms",
                r.right - r.left,
                r.bottom - r.top,
                t.elapsed().as_secs_f64() * 1000.0
            ),
            Err(e) => eprintln!("[overlay] copy failed: {e}"),
        }
    }

    /// 当前选区（屏幕内像素坐标，右、下不含），已裁到屏幕范围内。
    fn sel_rect(&self) -> RECT {
        match self.sel {
            Sel::None => RECT::default(),
            Sel::Done(r) => r,
            Sel::Dragging {
                anchor: (ax, ay),
                cur: (cx, cy),
            } => {
                let (w, h) = (self.cap.width() as i32, self.cap.height() as i32);
                RECT {
                    left: ax.min(cx).clamp(0, w),
                    top: ay.min(cy).clamp(0, h),
                    right: (ax.max(cx) + 1).clamp(0, w),
                    bottom: (ay.max(cy) + 1).clamp(0, h),
                }
            }
        }
    }

    fn render(&mut self) {
        self.draw(DXGI_PRESENT(0));
    }

    /// 画一帧并 Present。交换链只排一帧（SetMaximumFrameLatency(1)），上一帧还没上屏时
    /// 普通 Present 会等它；传 DXGI_PRESENT_DO_NOT_WAIT 则直接放弃这一帧。
    fn draw(&mut self, present: DXGI_PRESENT) {
        let Some(frame) = self.cap.frame.clone() else {
            return;
        };
        unsafe {
            if self.srv.as_ref().is_none_or(|(t, _)| *t != frame) {
                let mut v = None;
                if let Err(e) = self
                    .cap
                    .device
                    .CreateShaderResourceView(&frame, None, Some(&mut v))
                {
                    eprintln!("[overlay] create SRV failed: {e}");
                    return;
                }
                self.srv = v.map(|v| (frame.clone(), v));
            }
            let Some((_, srv)) = &self.srv else { return };
            let r = self.sel_rect();
            let p = Params {
                sel: [r.left as f32, r.top as f32, r.right as f32, r.bottom as f32],
                style: [DIM, self.border, 0.0, 0.0],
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
            let _ = self.swap.Present(0, present);
        }
    }

    /// 把遮罩设为前台窗口，Esc、回车才能收到。
    /// 返回用了哪种办法，写进日志。
    unsafe fn take_focus(&self) -> &'static str {
        unsafe {
            let is_fg = || GetForegroundWindow() == self.hwnd;
            if SetForegroundWindow(self.hwnd).as_bool() && is_fg() {
                return "direct";
            }
            // 系统只允许"最后一次输入来自本进程"的程序抢前台。热键来自低级钩子时本进程不满足，
            // 自己补发一个无效按键（和钩子里防开始菜单的是同一个）再试
            crate::hotkey::send_noop_key();
            if SetForegroundWindow(self.hwnd).as_bool() && is_fg() {
                return "noop-input";
            }
            // 最后的办法：临时挂到前台线程的输入队列上。对方线程卡死时可能连带我们，所以只作后备
            let fg = GetForegroundWindow();
            let fg_tid = GetWindowThreadProcessId(fg, None);
            let me = GetCurrentThreadId();
            let attached =
                fg_tid != 0 && fg_tid != me && AttachThreadInput(me, fg_tid, true).as_bool();
            let _ = BringWindowToTop(self.hwnd);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
            if attached {
                let _ = AttachThreadInput(me, fg_tid, false);
            }
            if is_fg() { "attach" } else { "FAILED" }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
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
    let r = crate::app::with_app(|app| app.overlay.as_mut()?.handle(hwnd, msg, wparam, lparam));
    match r {
        Some(Some(r)) => r,
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
