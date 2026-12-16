//! Direct2D 和 DirectWrite 的薄封装：用软件渲染在 32 位 DIB 上画图。
//!
//! 按钮栏在主线程画，译文图在工作线程画，各建一份。工厂是单线程的，不能跨线程用。

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::core::{Error, HSTRING, Result, w};
pub use windows_numerics::Vector2;

/// 中文界面字体。DirectWrite 会给它缺的字形自动找替代字体。
pub const UI_FONT: &str = "Microsoft YaHei UI";

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            Ok(Gfx {
                d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                dw: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
            })
        }
    }

    pub fn format(
        &self,
        family: &str,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
    ) -> Result<IDWriteTextFormat> {
        unsafe {
            self.dw.CreateTextFormat(
                &HSTRING::from(family),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )
        }
    }

    pub fn layout(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> Result<IDWriteTextLayout> {
        let s: Vec<u16> = text.encode_utf16().collect();
        unsafe { self.dw.CreateTextLayout(&s, format, max_w, max_h) }
    }

    /// 系统里有没有这个字体。
    pub fn has_family(&self, name: &str) -> bool {
        unsafe {
            let mut fonts = None;
            if self.dw.GetSystemFontCollection(&mut fonts, false).is_err() {
                return false;
            }
            let Some(fonts) = fonts else { return false };
            let mut index = 0;
            let mut exists = windows::core::BOOL(0);
            fonts
                .FindFamilyName(&HSTRING::from(name), &mut index, &mut exists)
                .is_ok()
                && exists.as_bool()
        }
    }
}

pub fn metrics(layout: &IDWriteTextLayout) -> DWRITE_TEXT_METRICS {
    let mut m = DWRITE_TEXT_METRICS::default();
    unsafe {
        let _ = layout.GetMetrics(&mut m);
    }
    m
}

/// 0xRRGGBB 加不透明度。
pub fn hex(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}

pub fn rgb(c: [u8; 3]) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(c[0]) / 255.0,
        g: f32::from(c[1]) / 255.0,
        b: f32::from(c[2]) / 255.0,
        a: 1.0,
    }
}

pub fn rect_f(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

pub fn rounded(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: r,
        radiusX: radius,
        radiusY: radius,
    }
}

/// 自上而下的 32 位 DIB，选进内存 DC。
struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_invalid() {
                SelectObject(self.dc, self.old);
            }
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bmp.into());
        }
    }
}

/// 一块画布：DIB 加绑在它上面的 D2D 渲染目标。
pub struct Canvas {
    dib: Dib,
    pub width: i32,
    pub height: i32,
    pub rt: ID2D1DCRenderTarget,
}

impl Canvas {
    /// alpha 为 true 时按预乘透明度画（分层窗口用），否则忽略透明度。
    pub fn new(gfx: &Gfx, width: i32, height: i32, alpha: bool) -> Result<Self> {
        let width = width.max(1);
        let height = height.max(1);
        unsafe {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DeleteObject(bmp.into());
                return Err(Error::from_thread());
            }
            let old = SelectObject(dc, bmp.into());
            let dib = Dib {
                dc,
                bmp,
                old,
                bits: bits.cast(),
            };
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: if alpha {
                        D2D1_ALPHA_MODE_PREMULTIPLIED
                    } else {
                        D2D1_ALPHA_MODE_IGNORE
                    },
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = gfx.d2d.CreateDCRenderTarget(&props)?;
            rt.BindDC(
                dib.dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
            )?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(Canvas {
                dib,
                width,
                height,
                rt,
            })
        }
    }

    pub fn hdc(&self) -> HDC {
        self.dib.dc
    }

    /// BGRA，每行 width * 4 字节。读之前要先 EndDraw。
    pub fn pixels(&self) -> &[u8] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.dib.bits, (self.width * self.height * 4) as usize)
        }
    }

    pub fn brush(&self, color: D2D1_COLOR_F) -> Result<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&color, None) }
    }

    /// 把一张 BGRA 图原样画到 (0, 0)。
    pub fn draw_image(&self, width: u32, height: u32, bgra: &[u8]) -> Result<()> {
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let bitmap = self.rt.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(bgra.as_ptr().cast()),
                width * 4,
                &props,
            )?;
            self.rt.DrawBitmap(
                &bitmap,
                None,
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 把 BGRA 存成 PNG，给人看效果用。
    pub(crate) fn save_png(path: &std::path::Path, width: u32, height: u32, bgra: &[u8]) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut rgba = bgra.to_vec();
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&rgba).unwrap();
    }

    pub(crate) fn tmp_dir() -> std::path::PathBuf {
        std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.delegate/tmp"))
    }

    #[test]
    fn canvas_draws_text() {
        let gfx = Gfx::new().unwrap();
        let canvas = Canvas::new(&gfx, 120, 40, false).unwrap();
        let format = gfx
            .format(UI_FONT, 20.0, DWRITE_FONT_WEIGHT_NORMAL)
            .unwrap();
        let layout = gfx.layout("翻译", &format, 120.0, 40.0).unwrap();
        let black = canvas.brush(hex(0x000000, 1.0)).unwrap();
        unsafe {
            canvas.rt.BeginDraw();
            canvas.rt.Clear(Some(&hex(0xFFFFFF, 1.0)));
            canvas.rt.DrawTextLayout(
                Vector2 { X: 4.0, Y: 4.0 },
                &layout,
                &black,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            canvas.rt.EndDraw(None, None).unwrap();
        }
        let dark = canvas
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] < 100)
            .count();
        assert!(dark > 20, "dark pixels {dark}");
        assert!(gfx.has_family(UI_FONT));
        assert!(!gfx.has_family("No Such Font 123"));
    }

    #[test]
    #[ignore]
    fn icon_pick() {
        let gfx = Gfx::new().unwrap();
        let picks = [
            0xE711u32, 0xE8C8, 0xE775, 0xE8C1, 0xE890, 0xE7B3, 0xF2B7, 0xE164, 0xE16F, 0xE97E,
            0xE8D2, 0xE7F8,
        ];
        let cell = 64;
        let canvas = Canvas::new(&gfx, picks.len() as i32 * cell, cell + 20, false).unwrap();
        let icon = gfx
            .format("Segoe Fluent Icons", 32.0, DWRITE_FONT_WEIGHT_NORMAL)
            .unwrap();
        let label = gfx
            .format("Consolas", 11.0, DWRITE_FONT_WEIGHT_NORMAL)
            .unwrap();
        let black = canvas.brush(hex(0x000000, 1.0)).unwrap();
        unsafe {
            canvas.rt.BeginDraw();
            canvas.rt.Clear(Some(&hex(0xFFFFFF, 1.0)));
            for (i, &cp) in picks.iter().enumerate() {
                let x = (i as i32 * cell) as f32;
                let l = gfx
                    .layout(&char::from_u32(cp).unwrap().to_string(), &icon, 64.0, 64.0)
                    .unwrap();
                canvas.rt.DrawTextLayout(
                    Vector2 {
                        X: x + 14.0,
                        Y: 8.0,
                    },
                    &l,
                    &black,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
                let l = gfx.layout(&format!("{cp:X}"), &label, 64.0, 20.0).unwrap();
                canvas.rt.DrawTextLayout(
                    Vector2 {
                        X: x + 16.0,
                        Y: 66.0,
                    },
                    &l,
                    &black,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
            canvas.rt.EndDraw(None, None).unwrap();
        }
        save_png(
            &tmp_dir().join("icon-pick.png"),
            canvas.width as u32,
            canvas.height as u32,
            canvas.pixels(),
        );
    }

    /// 图标字体的样张，挑图标用：cargo test icon_sheet -- --ignored
    #[test]
    #[ignore]
    fn icon_sheet() {
        let gfx = Gfx::new().unwrap();
        let cell = 40;
        let (cols, rows) = (32, 16);
        let base = 0xE700u32;
        let canvas = Canvas::new(&gfx, cols * cell + 50, rows * cell, false).unwrap();
        let icon = gfx
            .format("Segoe Fluent Icons", 20.0, DWRITE_FONT_WEIGHT_NORMAL)
            .unwrap();
        let label = gfx
            .format("Consolas", 11.0, DWRITE_FONT_WEIGHT_NORMAL)
            .unwrap();
        let black = canvas.brush(hex(0x000000, 1.0)).unwrap();
        let gray = canvas.brush(hex(0x888888, 1.0)).unwrap();
        unsafe {
            canvas.rt.BeginDraw();
            canvas.rt.Clear(Some(&hex(0xFFFFFF, 1.0)));
            for r in 0..rows {
                let row_base = base + (r * cols) as u32;
                let l = gfx
                    .layout(&format!("{row_base:X}"), &label, 50.0, 20.0)
                    .unwrap();
                canvas.rt.DrawTextLayout(
                    Vector2 {
                        X: 2.0,
                        Y: (r * cell + 12) as f32,
                    },
                    &l,
                    &gray,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
                for c in 0..cols {
                    let ch = char::from_u32(row_base + c as u32).unwrap();
                    let l = gfx.layout(&ch.to_string(), &icon, 40.0, 40.0).unwrap();
                    canvas.rt.DrawTextLayout(
                        Vector2 {
                            X: (50 + c * cell + 10) as f32,
                            Y: (r * cell + 8) as f32,
                        },
                        &l,
                        &black,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
            }
            canvas.rt.EndDraw(None, None).unwrap();
        }
        save_png(
            &tmp_dir().join("icons.png"),
            canvas.width as u32,
            canvas.height as u32,
            canvas.pixels(),
        );
    }
}
