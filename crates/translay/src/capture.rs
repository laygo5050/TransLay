//! 截屏：D3D11 设备 + DXGI 桌面复制（Desktop Duplication）。
//!
//! 不用 GDI：实测截全屏很慢，锁屏或切换桌面时还会出错。
//! 每块显示器一个 Capture。桌面复制只能用显示器所在显卡上的设备，所以按显卡建设备，
//! 同一块显卡上的几块显示器共用一个。

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::core::{BOOL, Error, Interface, Result};

/// CPU 内存里的一块图像：BGRA，每像素 4 字节，行与行紧挨着（stride = width * 4），alpha 恒为 255。
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Image {
    /// 不透明的全黑图。拼接几块屏幕时打底，选区盖到显示器以外的地方就是黑色。
    pub fn black(width: u32, height: u32) -> Self {
        let mut data = vec![0u8; width as usize * height as usize * 4];
        for px in data.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Image {
            width,
            height,
            data,
        }
    }

    /// 把 `src` 贴到 (x, y)，超出范围的部分裁掉。
    pub fn paste(&mut self, src: &Image, x: i32, y: i32) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + src.width as i32).min(self.width as i32);
        let y1 = (y + src.height as i32).min(self.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let n = (x1 - x0) as usize * 4;
        for dy in y0..y1 {
            let s = ((dy - y) as usize * src.width as usize + (x0 - x) as usize) * 4;
            let d = (dy as usize * self.width as usize + x0 as usize) * 4;
            self.data[d..d + n].copy_from_slice(&src.data[s..s + n]);
        }
    }
}

pub struct Capture {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    output: IDXGIOutput1,
    dup: Option<IDXGIOutputDuplication>,
    /// 显示器的设备名（如 \\.\DISPLAY1），写日志用。
    pub name: String,
    /// 这块屏幕在虚拟桌面里的位置，物理像素。
    pub rect: RECT,
    rotation: DXGI_MODE_ROTATION,
    /// 最近一次抓到的画面（GPU 上的副本）。屏幕转了方向时，它仍是面板原本的方向，
    /// 桌面坐标要经 `texel_transform` 换算。
    pub frame: Option<ID3D11Texture2D>,
}

/// 给每块接在桌面上的显示器建一个 Capture。某块屏幕复制失败（比如驱动不支持）就跳过并记日志，
/// 一块都建不成才返回错误。
pub fn capture_all() -> Result<Vec<Capture>> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut caps = Vec::new();
        let mut last_err = None;
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            a += 1;
            let mut gpu = None;
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                o += 1;
                let desc = output.GetDesc()?;
                if !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                match Capture::open(&adapter, &mut gpu, &output, &desc) {
                    Ok(c) => caps.push(c),
                    Err(e) => {
                        eprintln!("[capture] skip {}: {e}", device_name(&desc));
                        last_err = Some(e);
                    }
                }
            }
        }
        if caps.is_empty() {
            return Err(last_err
                .unwrap_or_else(|| Error::new(DXGI_ERROR_NOT_FOUND, "找不到接在桌面上的显示器")));
        }
        Ok(caps)
    }
}

/// 当前各显示器的位置（物理像素，排好序）。和建遮罩时的比一比，就知道显示器布局有没有变。
pub fn monitor_rects() -> Vec<RECT> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> BOOL {
        unsafe { (*(data.0 as *mut Vec<RECT>)).push(*r) };
        true.into()
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v.sort_by_key(|r| (r.left, r.top, r.right, r.bottom));
    v
}

impl Capture {
    /// `gpu` 是这块显卡上已经建好的设备，第一次用到时才建。
    unsafe fn open(
        adapter: &IDXGIAdapter1,
        gpu: &mut Option<(ID3D11Device, ID3D11DeviceContext)>,
        output: &IDXGIOutput,
        desc: &DXGI_OUTPUT_DESC,
    ) -> Result<Self> {
        unsafe {
            let (device, context) = match gpu {
                Some(g) => g.clone(),
                None => gpu.insert(create_device(adapter)?).clone(),
            };
            let mut cap = Capture {
                device,
                context,
                output: output.cast()?,
                dup: None,
                name: device_name(desc),
                rect: desc.DesktopCoordinates,
                rotation: desc.Rotation,
                frame: None,
            };
            cap.duplicate()?;
            Ok(cap)
        }
    }

    pub fn width(&self) -> u32 {
        (self.rect.right - self.rect.left) as u32
    }

    pub fn height(&self) -> u32 {
        (self.rect.bottom - self.rect.top) as u32
    }

    /// 屏幕内桌面方向的像素 (x, y) 在 `frame` 里的位置，见 `transform`。
    pub fn texel_transform(&self) -> [i32; 6] {
        transform(self.rotation, self.width() as i32, self.height() as i32)
    }

    /// 复制出来的纹理应有的尺寸：转了 90° 或 270° 时宽高对调。
    fn texture_size(&self) -> (u32, u32) {
        match self.rotation {
            DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270 => {
                (self.height(), self.width())
            }
            _ => (self.width(), self.height()),
        }
    }

    fn duplicate(&mut self) -> Result<()> {
        self.dup = None;
        self.dup = Some(unsafe { self.output.DuplicateOutput(&self.device)? });
        Ok(())
    }

    /// 抓一帧存到 `self.frame`，返回 true。`timeout_ms` 内画面没有变化（或者只有鼠标指针变了）
    /// 就保留上一帧，返回 false。刚建好时 `frame` 是 None，直到抓到第一帧真正的桌面画面。
    /// 显示器的分辨率、方向或位置变了会返回错误，这时要整个重建，不能沿用这个 Capture。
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
                    // LastPresentTime 为 0 表示这一帧只有鼠标指针变了，桌面画面没更新。
                    // 刚建好的复制（启动、休眠唤醒）第一帧常常就是这样，纹理里还是全黑，不能当截图；
                    // 已经有画面时，画面也没变，留着上一帧就行，省一次整屏复制
                    let image = info.LastPresentTime != 0;
                    let stored = match res {
                        Some(r) if image => {
                            r.cast::<ID3D11Texture2D>().and_then(|t| self.store(&t))
                        }
                        Some(_) => Ok(()),
                        None => Err(E_POINTER.into()),
                    };
                    unsafe {
                        let _ = dup.ReleaseFrame();
                    }
                    stored?;
                    return Ok(image);
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                // 切换桌面（UAC、锁屏）和显示设置变化都会让复制失效。前者重建复制就行；
                // 后者这块屏幕的位置、尺寸都不对了，交给上层整个重建
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST && !retried => {
                    self.dup = None;
                    let d = unsafe { self.output.GetDesc()? };
                    if d.DesktopCoordinates != self.rect
                        || d.Rotation != self.rotation
                        || !d.AttachedToDesktop.as_bool()
                    {
                        return Err(Error::new(E_CHANGED_STATE, "显示器设置变了"));
                    }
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
            // 尺寸对不上说明显示设置已经变了，只是还没收到通知
            if (d.Width, d.Height) != self.texture_size() {
                return Err(Error::new(E_CHANGED_STATE, "截屏尺寸和显示器对不上"));
            }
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

    /// 把最近一帧里 `r`（这块屏幕内的桌面方向像素坐标，右、下不含）范围的像素读回 CPU。
    pub fn read_region(&self, r: RECT) -> Result<Image> {
        if r.left < 0
            || r.top < 0
            || r.right <= r.left
            || r.bottom <= r.top
            || r.right > self.width() as i32
            || r.bottom > self.height() as i32
        {
            return Err(E_INVALIDARG.into());
        }
        let t = self.texel_transform();
        let a = apply(&t, r.left, r.top);
        let b = apply(&t, r.right - 1, r.bottom - 1);
        let src = RECT {
            left: a.0.min(b.0),
            top: a.1.min(b.1),
            right: a.0.max(b.0) + 1,
            bottom: a.1.max(b.1) + 1,
        };
        let raw = self.read_texels(src)?;
        Ok(unrotate(raw, (src.left, src.top), &t, r))
    }

    /// 按纹理坐标读回 `r` 范围的像素（不管方向）。
    fn read_texels(&self, r: RECT) -> Result<Image> {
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
            for px in data.as_chunks_mut::<4>().0 {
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

unsafe fn create_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    unsafe {
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let missing = || Error::from(E_POINTER);
        Ok((device.ok_or_else(missing)?, context.ok_or_else(missing)?))
    }
}

fn device_name(desc: &DXGI_OUTPUT_DESC) -> String {
    let n = desc.DeviceName.iter().position(|&c| c == 0).unwrap_or(32);
    String::from_utf16_lossy(&desc.DeviceName[..n])
}

const IDENTITY: [i32; 6] = [1, 0, 0, 0, 1, 0];

/// 屏幕转了方向时，桌面复制给的纹理仍是面板原本的方向。返回桌面方向的像素 (x, y)
/// （屏幕内坐标，屏幕宽 `w` 高 `h`）在纹理里的位置：
/// `sx = t[0]*x + t[1]*y + t[2]`，`sy = t[3]*x + t[4]*y + t[5]`。
/// 对应关系取自微软 DesktopDuplication 示例的 SetDirtyVert，单元测试里核对过。
fn transform(rotation: DXGI_MODE_ROTATION, w: i32, h: i32) -> [i32; 6] {
    match rotation {
        DXGI_MODE_ROTATION_ROTATE90 => [0, 1, 0, -1, 0, w - 1],
        DXGI_MODE_ROTATION_ROTATE180 => [-1, 0, w - 1, 0, -1, h - 1],
        DXGI_MODE_ROTATION_ROTATE270 => [0, -1, h - 1, 1, 0, 0],
        _ => IDENTITY,
    }
}

fn apply(t: &[i32; 6], x: i32, y: i32) -> (i32, i32) {
    (t[0] * x + t[1] * y + t[2], t[3] * x + t[4] * y + t[5])
}

/// `raw` 是从纹理里以 `origin` 为左上角读出的一块，按 `t` 转回桌面方向的 `r`。
fn unrotate(raw: Image, origin: (i32, i32), t: &[i32; 6], r: RECT) -> Image {
    if *t == IDENTITY {
        return raw;
    }
    let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
    let mut data = Vec::with_capacity(w as usize * h as usize * 4);
    for y in r.top..r.bottom {
        for x in r.left..r.right {
            let (sx, sy) = apply(t, x, y);
            let i = ((sy - origin.1) as usize * raw.width as usize + (sx - origin.0) as usize) * 4;
            data.extend_from_slice(&raw.data[i..i + 4]);
        }
    }
    Image {
        width: w,
        height: h,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROTATIONS: [DXGI_MODE_ROTATION; 4] = [
        DXGI_MODE_ROTATION_IDENTITY,
        DXGI_MODE_ROTATION_ROTATE90,
        DXGI_MODE_ROTATION_ROTATE180,
        DXGI_MODE_ROTATION_ROTATE270,
    ];

    fn tex_size(rot: DXGI_MODE_ROTATION, w: i32, h: i32) -> (i32, i32) {
        match rot {
            DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270 => (h, w),
            _ => (w, h),
        }
    }

    /// 微软 DesktopDuplication 示例里纹理像素 (sx, sy) 落到桌面的位置（由它换算脏矩形的公式得来）。
    fn sample_dest(rot: DXGI_MODE_ROTATION, w: i32, h: i32, sx: i32, sy: i32) -> (i32, i32) {
        match rot {
            DXGI_MODE_ROTATION_ROTATE90 => (w - 1 - sy, sx),
            DXGI_MODE_ROTATION_ROTATE180 => (w - 1 - sx, h - 1 - sy),
            DXGI_MODE_ROTATION_ROTATE270 => (sy, h - 1 - sx),
            _ => (sx, sy),
        }
    }

    #[test]
    fn transform_matches_microsoft_sample() {
        let (w, h) = (5, 3);
        for rot in ROTATIONS {
            let t = transform(rot, w, h);
            let (tw, th) = tex_size(rot, w, h);
            for sy in 0..th {
                for sx in 0..tw {
                    let (dx, dy) = sample_dest(rot, w, h, sx, sy);
                    assert!((0..w).contains(&dx) && (0..h).contains(&dy), "{rot:?}");
                    assert_eq!(apply(&t, dx, dy), (sx, sy), "{rot:?} at ({dx}, {dy})");
                }
            }
        }
    }

    #[test]
    fn read_region_math_undoes_rotation() {
        let (w, h) = (7, 4);
        // 桌面上每个像素的值都不同
        let desk = |x: i32, y: i32| [x as u8, y as u8, (x * 16 + y) as u8, 255];
        for rot in ROTATIONS {
            let t = transform(rot, w, h);
            let (tw, th) = tex_size(rot, w, h);
            // 按 transform 摆出纹理
            let mut tex = Image::black(tw as u32, th as u32);
            for y in 0..h {
                for x in 0..w {
                    let (sx, sy) = apply(&t, x, y);
                    let i = ((sy * tw + sx) * 4) as usize;
                    tex.data[i..i + 4].copy_from_slice(&desk(x, y));
                }
            }
            // 和 read_region 一样：先换算出纹理里的范围，裁出来，再转回去
            let r = RECT {
                left: 2,
                top: 1,
                right: 6,
                bottom: 3,
            };
            let a = apply(&t, r.left, r.top);
            let b = apply(&t, r.right - 1, r.bottom - 1);
            let (l, tp) = (a.0.min(b.0), a.1.min(b.1));
            let (rw, rh) = (a.0.max(b.0) + 1 - l, a.1.max(b.1) + 1 - tp);
            let mut raw = Image::black(rw as u32, rh as u32);
            raw.paste(&tex, -l, -tp);
            let img = unrotate(raw, (l, tp), &t, r);
            assert_eq!((img.width, img.height), (4, 2), "{rot:?}");
            for y in 0..2 {
                for x in 0..4 {
                    let i = ((y * 4 + x) * 4) as usize;
                    assert_eq!(
                        img.data[i..i + 4],
                        desk(r.left + x, r.top + y),
                        "{rot:?} at ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn paste_clips_to_bounds() {
        let mut dst = Image::black(4, 3);
        let mut src = Image::black(3, 2);
        for (i, px) in src.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = i as u8 + 1;
        }
        // 左上越界一格：src 的 (1,1) 落到 dst 的 (0,0)
        dst.paste(&src, -1, -1);
        assert_eq!(dst.data[0], 5);
        assert_eq!(dst.data[4], 6);
        assert_eq!(dst.data[8], 0);
        assert_eq!(dst.data[4 * 4], 0);
        // 右下越界：只贴进去一个像素
        let mut dst = Image::black(4, 3);
        dst.paste(&src, 3, 2);
        assert_eq!(dst.data[(2 * 4 + 3) * 4], 1);
        assert_eq!(dst.data.iter().filter(|&&b| b != 0 && b != 255).count(), 1);
        // 完全在外面：什么都不变
        let mut dst = Image::black(4, 3);
        dst.paste(&src, 10, 10);
        assert!(
            dst.data
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 0, 255])
        );
    }
}
