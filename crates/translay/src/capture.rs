//! 截屏：D3D11 设备 + DXGI 桌面复制（Desktop Duplication）。
//!
//! 不用 GDI：实测截全屏很慢，锁屏或切换桌面时还会出错。
//! 目前只处理主显示器（包含桌面原点的那块屏幕），多显示器见 RESEARCH.md 待办 4。

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Error, Interface, Result};

/// CPU 内存里的一块图像：BGRA，每像素 4 字节，行与行紧挨着（stride = width * 4），alpha 恒为 255。
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub struct Capture {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    output: IDXGIOutput1,
    dup: Option<IDXGIOutputDuplication>,
    /// 这块屏幕在虚拟桌面里的位置，物理像素。
    pub rect: RECT,
    /// 最近一次抓到的画面（GPU 上的副本）。
    pub frame: Option<ID3D11Texture2D>,
}

impl Capture {
    /// 在主显示器所在的显卡上建设备，并开始复制这块屏幕。
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut a = 0;
            while let Ok(adapter) = factory.EnumAdapters1(a) {
                a += 1;
                let mut o = 0;
                while let Ok(output) = adapter.EnumOutputs(o) {
                    o += 1;
                    let desc = output.GetDesc()?;
                    let r = desc.DesktopCoordinates;
                    let primary = r.left <= 0 && r.top <= 0 && r.right > 0 && r.bottom > 0;
                    if !desc.AttachedToDesktop.as_bool() || !primary {
                        continue;
                    }
                    let mut device = None;
                    let mut context = None;
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )?;
                    let mut cap = Capture {
                        device: device.ok_or_else(|| Error::from(E_POINTER))?,
                        context: context.ok_or_else(|| Error::from(E_POINTER))?,
                        output: output.cast()?,
                        dup: None,
                        rect: r,
                        frame: None,
                    };
                    cap.duplicate()?;
                    return Ok(cap);
                }
            }
            Err(Error::new(DXGI_ERROR_NOT_FOUND, "找不到主显示器"))
        }
    }

    pub fn width(&self) -> u32 {
        (self.rect.right - self.rect.left) as u32
    }

    pub fn height(&self) -> u32 {
        (self.rect.bottom - self.rect.top) as u32
    }

    fn duplicate(&mut self) -> Result<()> {
        self.dup = None;
        self.dup = Some(unsafe { self.output.DuplicateOutput(&self.device)? });
        Ok(())
    }

    /// 抓一帧存到 `self.frame`，返回 true。`timeout_ms` 内画面没有变化就保留上一帧，返回 false。
    pub fn grab(&mut self, timeout_ms: u32) -> Result<bool> {
        let mut retried = false;
        loop {
            if self.dup.is_none() {
                self.duplicate()?;
            }
            let dup = self.dup.clone().ok_or_else(|| Error::from(E_POINTER))?;
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            let timeout = if retried { 100 } else { timeout_ms };
            match unsafe { dup.AcquireNextFrame(timeout, &mut info, &mut res) } {
                Ok(()) => {
                    let stored = match res {
                        Some(r) => r.cast::<ID3D11Texture2D>().and_then(|t| self.store(&t)),
                        None => Err(E_POINTER.into()),
                    };
                    unsafe {
                        let _ = dup.ReleaseFrame();
                    }
                    stored?;
                    return Ok(true);
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                // 分辨率变化、切换桌面等会让复制失效：重建一次再取
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST && !retried => {
                    self.dup = None;
                    retried = true;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// 把复制出来的帧拷进自己的纹理（复制接口的那张纹理在 ReleaseFrame 后就不能用了）。
    fn store(&mut self, src: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            let reuse = self.frame.as_ref().is_some_and(|f| {
                let mut fd = D3D11_TEXTURE2D_DESC::default();
                f.GetDesc(&mut fd);
                fd.Width == d.Width && fd.Height == d.Height && fd.Format == d.Format
            });
            if !reuse {
                d.Usage = D3D11_USAGE_DEFAULT;
                d.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
                d.CPUAccessFlags = 0;
                d.MiscFlags = 0;
                let mut t = None;
                self.device.CreateTexture2D(&d, None, Some(&mut t))?;
                self.frame = t;
            }
            let frame = self.frame.as_ref().ok_or_else(|| Error::from(E_POINTER))?;
            self.context.CopyResource(frame, src);
        }
        Ok(())
    }

    /// 把最近一帧里 `r`（这块屏幕内的像素坐标）范围的像素读回 CPU。
    pub fn read_region(&self, r: RECT) -> Result<Image> {
        let frame = self.frame.as_ref().ok_or_else(|| Error::from(E_FAIL))?;
        if r.left < 0 || r.top < 0 || r.right <= r.left || r.bottom <= r.top {
            return Err(E_INVALIDARG.into());
        }
        let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            frame.GetDesc(&mut d);
            if r.right as u32 > d.Width || r.bottom as u32 > d.Height {
                return Err(E_INVALIDARG.into());
            }
            d.Width = w;
            d.Height = h;
            d.Usage = D3D11_USAGE_STAGING;
            d.BindFlags = 0;
            d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            d.MiscFlags = 0;
            let mut staging = None;
            self.device.CreateTexture2D(&d, None, Some(&mut staging))?;
            let staging = staging.ok_or_else(|| Error::from(E_POINTER))?;
            let src_box = D3D11_BOX {
                left: r.left as u32,
                top: r.top as u32,
                front: 0,
                right: r.right as u32,
                bottom: r.bottom as u32,
                back: 1,
            };
            self.context
                .CopySubresourceRegion(&staging, 0, 0, 0, 0, frame, 0, Some(&src_box));
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let row_bytes = w as usize * 4;
            let mut data = Vec::with_capacity(row_bytes * h as usize);
            for y in 0..h as usize {
                let row = (m.pData as *const u8).add(y * m.RowPitch as usize);
                data.extend_from_slice(std::slice::from_raw_parts(row, row_bytes));
            }
            self.context.Unmap(&staging, 0);
            // 桌面复制出来的 alpha 没有意义，统一设成不透明
            for px in data.chunks_exact_mut(4) {
                px[3] = 255;
            }
            Ok(Image {
                width: w,
                height: h,
                data,
            })
        }
    }
}
