//! 把译文画回截图原来的位置：先用背景色盖掉原文，再按原来的字号和颜色排上译文，放不下就缩小。

use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::Result;

use crate::capture::Image;
use crate::gfx::{self, Canvas, Gfx, UI_FONT, Vector2};
use crate::layout::{Block, Rect, Rgb, dist, pixel};

/// 译文字号（像素）= OCR 框高 × 这个系数。
const FONT_PER_BOX: f32 = 0.66;
/// 汉字的视觉中心在基线上方多少个字号。行框中心对准它，汉字才显得上下居中。
const CJK_CENTER: f32 = 0.38;
/// 依次试的缩放比例。最小那个还放不下就让它超出去。
const SCALES: [f32; 9] = [1.0, 0.92, 0.85, 0.78, 0.72, 0.66, 0.6, 0.55, 0.5];
/// 和背景差这么多就算有东西（文字、图标、线），排字时不往那里伸。
const INK: i32 = 40;

/// 返回一张新图：有译文的段落换成译文，其他地方和原图一样。targets 和 blocks 一一对应。
pub fn compose(
    gfx: &Gfx,
    src: &Image,
    blocks: &[Block],
    targets: &[Option<String>],
) -> Result<Image> {
    let (w, h) = (src.width, src.height);
    let mut base = Image {
        width: w,
        height: h,
        data: src.data.clone(),
    };
    for (b, t) in blocks.iter().zip(targets) {
        if t.is_some() {
            for (r, bg) in b.rows.iter().zip(&b.row_bg) {
                erase(&mut base, *r, *bg);
            }
        }
    }
    let canvas = Canvas::new(gfx, w as i32, h as i32, false)?;
    unsafe { canvas.rt.BeginDraw() };
    let drawn = (|| -> Result<()> {
        canvas.draw_image(w, h, &base.data)?;
        for (b, t) in blocks.iter().zip(targets) {
            if let Some(t) = t {
                draw_block(gfx, &canvas, src, b, t)?;
            }
        }
        Ok(())
    })();
    let ended = unsafe { canvas.rt.EndDraw(None, None) };
    drawn?;
    ended?;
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

/// 盖掉一行原文：整个框填背景色。不填渐变：框边压着按钮边框时，渐变会把边框色抹进来。
fn erase(img: &mut Image, r: Rect, bg: Rgb) {
    let x0 = r.left.max(0) as usize;
    let x1 = r.right.min(img.width as i32).max(r.left.max(0)) as usize;
    for y in r.top.max(0)..r.bottom.min(img.height as i32) {
        let row = y as usize * img.width as usize * 4;
        for px in img.data[row + x0 * 4..row + x1 * 4].as_chunks_mut::<4>().0 {
            *px = [bg[2], bg[1], bg[0], 255];
        }
    }
}

struct Placed {
    layout: IDWriteTextLayout,
    x: f32,
    y: f32,
}

fn draw_block(gfx: &Gfx, canvas: &Canvas, src: &Image, b: &Block, text: &str) -> Result<()> {
    let placed = fit(gfx, src, b, text)?;
    let brush = canvas.brush(gfx::rgb(b.fg))?;
    unsafe {
        canvas.rt.DrawTextLayout(
            Vector2 {
                X: placed.x,
                Y: placed.y,
            },
            &placed.layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }
    Ok(())
}

/// 找最大的、放得下的字号。单行先试不换行（可以往右边的空白处伸），多行按原来的行距换行（可以往下边的空白处伸）。
fn fit(gfx: &Gfx, src: &Image, b: &Block, text: &str) -> Result<Placed> {
    let n = b.rows.len();
    let h = b.line_h.max(1.0);
    let weight = if b.bold {
        DWRITE_FONT_WEIGHT_SEMI_BOLD
    } else {
        DWRITE_FONT_WEIGHT_NORMAL
    };
    let f0 = (h * FONT_PER_BOX).max(6.0);
    let first = b.rows[0];
    let bg = b.row_bg[0];
    let width0 = b.bounds.width().max(1) as f32;
    let left = b.bounds.left as f32;
    let mid = first.middle();

    if n == 1 {
        let wide = width0 + clean_right(src, first, bg) as f32;
        for s in SCALES {
            let f = f0 * s;
            let line = h.max(f * 1.25);
            let fmt = format(gfx, f, weight, line, false, false)?;
            let layout = gfx.layout(text, &fmt, 100_000.0, line)?;
            let w = gfx::metrics(&layout).width;
            if w > wide + 0.5 {
                continue;
            }
            let center = b.center && w <= width0;
            unsafe {
                layout.SetMaxWidth(if center { width0 } else { wide })?;
                if center {
                    layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                }
            }
            return Ok(Placed {
                layout,
                x: left,
                y: mid - line / 2.0,
            });
        }
    }

    let pitch = if n > 1 {
        (b.rows[n - 1].top - first.top) as f32 / (n - 1) as f32
    } else {
        h * 1.3
    };
    let wrap_w = if n == 1 {
        width0 + clean_right(src, first, bg) as f32
    } else {
        width0
    };
    let avail = (b.bounds.bottom - first.top) as f32
        + clean_down(src, b.bounds, bg, (pitch * 2.0) as i32) as f32;
    let mut last = None;
    for s in SCALES {
        let f = f0 * s;
        let line = (pitch * s).max(f * 1.15);
        let fmt = format(gfx, f, weight, line, true, b.center)?;
        let layout = gfx.layout(text, &fmt, wrap_w, 100_000.0)?;
        let m = gfx::metrics(&layout);
        let need = (m.lineCount.max(1) - 1) as f32 * line + h * s;
        if m.width <= wrap_w + 0.5 && need <= avail + 1.0 {
            return Ok(Placed {
                layout,
                x: left,
                y: mid - line / 2.0,
            });
        }
        last = Some((layout, line));
    }
    let (layout, line) = last.expect("SCALES 不为空");
    Ok(Placed {
        layout,
        x: left,
        y: mid - line / 2.0,
    })
}

fn format(
    gfx: &Gfx,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    line: f32,
    wrap: bool,
    center: bool,
) -> Result<IDWriteTextFormat> {
    let fmt = gfx.format(UI_FONT, size, weight)?;
    unsafe {
        fmt.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        })?;
        if center {
            fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        }
        fmt.SetLineSpacing(
            DWRITE_LINE_SPACING_METHOD_UNIFORM,
            line,
            line / 2.0 + CJK_CENTER * size,
        )?;
    }
    Ok(fmt)
}

/// 行右边连续多少像素是空白（只有背景色），留一点边距。
fn clean_right(src: &Image, r: Rect, bg: Rgb) -> i32 {
    let margin = (r.height() / 4).max(2);
    let mut x = r.right;
    while x < src.width as i32 && (r.top..r.bottom).all(|y| dist(pixel(src, x, y), bg) <= INK) {
        x += 1;
    }
    (x - r.right - margin).max(0)
}

/// 段落下面连续多少像素是空白，最多看 limit 行。
fn clean_down(src: &Image, b: Rect, bg: Rgb, limit: i32) -> i32 {
    let margin = 2;
    let end = (b.bottom + limit).min(src.height as i32);
    let mut y = b.bottom;
    while y < end && (b.left..b.right).all(|x| dist(pixel(src, x, y), bg) <= INK) {
        y += 1;
    }
    (y - b.bottom - margin).max(0)
}
