//! 选区上的标注。坐标是底图像素。屏幕上的画布和 `Board::compose` 都走 `draw`。

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::Result;

use crate::capture::Image;
use crate::gfx::{self, Gfx, UI_FONT, Vector2};

pub const DEFAULT_COLOR: u32 = 0xE53935;
/// 三档里的中档。
pub const DEFAULT_LEVEL: u8 = 1;

#[derive(Clone)]
pub enum Shape {
    Rect {
        a: (f32, f32),
        b: (f32, f32),
        color: u32,
        width: f32,
    },
    Ellipse {
        a: (f32, f32),
        b: (f32, f32),
        color: u32,
        width: f32,
    },
    Arrow {
        from: (f32, f32),
        to: (f32, f32),
        color: u32,
        width: f32,
    },
    Pen {
        points: Vec<(f32, f32)>,
        color: u32,
        width: f32,
    },
    Mosaic {
        points: Vec<(f32, f32)>,
        cell: u32,
        width: f32,
    },
    Text {
        at: (f32, f32),
        text: String,
        color: u32,
        size: f32,
    },
}

/// 线宽 2/4/6 像素，再乘选区所在屏的缩放。
pub fn stroke_width(level: u8, scale: f32) -> f32 {
    let base = match level {
        0 => 2.0,
        1 => 4.0,
        _ => 6.0,
    };
    base * if scale > 0.0 { scale } else { 1.0 }
}

/// 文字字号 16/22/30，不随缩放放大（渲染目标按 96 DPI，1 单位就是 1 像素）。
pub fn text_size(level: u8) -> f32 {
    match level {
        0 => 16.0,
        1 => 22.0,
        _ => 30.0,
    }
}

/// 马赛克格子 8/12/18。
pub fn mosaic_cell(level: u8) -> u32 {
    match level {
        0 => 8,
        1 => 12,
        _ => 18,
    }
}

/// 按住 Shift 时，把终点收到和起点等宽高的角上。方向跟拖动一致，零分量当成正方向。
pub fn constrain_square(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let side = dx.abs().max(dy.abs());
    if side == 0.0 {
        return a;
    }
    let sx = if dx >= 0.0 { side } else { -side };
    let sy = if dy >= 0.0 { side } else { -side };
    (a.0 + sx, a.1 + sy)
}

/// 去掉相邻的重复点，不相邻的同样坐标保留。
pub fn dedup_points(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out = Vec::with_capacity(points.len());
    for &p in points {
        if out.last().copied() != Some(p) {
            out.push(p);
        }
    }
    out
}

/// 箭头几何。尖端就是终点；底边垂直于箭身，宽是长的 0.8；线身画到 `line_end`（底边中点）。
#[derive(Clone, Copy, Debug)]
pub struct ArrowGeom {
    pub tip: (f32, f32),
    pub base_left: (f32, f32),
    pub base_right: (f32, f32),
    /// 底边中点，线身画到这里为止。
    pub line_end: (f32, f32),
}

pub fn arrow_geometry(from: (f32, f32), to: (f32, f32), width: f32) -> Option<ArrowGeom> {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-3 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let length = (width.max(0.0) * 4.0).max(10.0);
    let base_width = length * 0.8;
    let half = base_width * 0.5;
    let bx = to.0 - ux * length;
    let by = to.1 - uy * length;
    let px = -uy;
    let py = ux;
    Some(ArrowGeom {
        tip: to,
        base_left: (bx + px * half, by + py * half),
        base_right: (bx - px * half, by - py * half),
        line_end: (bx, by),
    })
}

/// 拖动不到 4 像素就不生成箭头。
pub fn arrow_too_short(from: (f32, f32), to: (f32, f32)) -> bool {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    dx * dx + dy * dy < 16.0
}

/// 马赛克笔宽是 `cell * 3`。返回被扫到的格子，按行优先排好。
pub fn mosaic_cells(img_w: u32, img_h: u32, points: &[(f32, f32)], cell: u32) -> Vec<(u32, u32)> {
    cells_under_stroke(img_w, img_h, points, cell, cell as f32 * 3.0)
}

fn cells_under_stroke(
    img_w: u32,
    img_h: u32,
    points: &[(f32, f32)],
    cell: u32,
    stroke: f32,
) -> Vec<(u32, u32)> {
    if cell == 0 || img_w == 0 || img_h == 0 || stroke <= 0.0 {
        return Vec::new();
    }
    let points = dedup_points(points);
    if points.is_empty() {
        return Vec::new();
    }
    let radius = stroke * 0.5;
    let cols = img_w.div_ceil(cell);
    let rows = img_h.div_ceil(cell);
    let (min_x, max_x, min_y, max_y) = points.iter().fold(
        (f32::MAX, f32::MIN, f32::MAX, f32::MIN),
        |(x0, x1, y0, y1), p| (x0.min(p.0), x1.max(p.0), y0.min(p.1), y1.max(p.1)),
    );
    let cell_f = cell as f32;
    let c0 = ((min_x - radius) / cell_f).floor().max(0.0) as u32;
    let r0 = ((min_y - radius) / cell_f).floor().max(0.0) as u32;
    // 右、下用 floor 再加一格：笔刚好擦到格子左/上边时，ceil 配半开区间会把这格漏掉。
    let c1 = cell_end(max_x, radius, cell_f, cols);
    let r1 = cell_end(max_y, radius, cell_f, rows);
    let mut hit = Vec::new();
    for row in r0..r1 {
        for col in c0..c1 {
            let rect = (
                (col * cell) as f32,
                (row * cell) as f32,
                ((col + 1) * cell) as f32,
                ((row + 1) * cell) as f32,
            );
            if stroke_hits_rect(&points, radius, rect) {
                hit.push((col, row));
            }
        }
    }
    hit
}

fn cell_end(max: f32, radius: f32, cell: f32, limit: u32) -> u32 {
    let v = ((max + radius) / cell).floor();
    if v < 0.0 {
        0
    } else {
        (v as u32).saturating_add(1).min(limit)
    }
}

fn stroke_hits_rect(points: &[(f32, f32)], radius: f32, rect: (f32, f32, f32, f32)) -> bool {
    if points.len() == 1 {
        return dist_seg_rect(points[0], points[0], rect) <= radius;
    }
    points
        .windows(2)
        .any(|w| dist_seg_rect(w[0], w[1], rect) <= radius)
}

/// 线段到轴对齐矩形的距离。不相交时，最近点落在端点或角上。
fn dist_seg_rect(a: (f32, f32), b: (f32, f32), rect: (f32, f32, f32, f32)) -> f32 {
    if seg_hits_rect(a, b, rect) {
        return 0.0;
    }
    let mut d = dist_point_rect(a, rect).min(dist_point_rect(b, rect));
    let corners = [
        (rect.0, rect.1),
        (rect.2, rect.1),
        (rect.0, rect.3),
        (rect.2, rect.3),
    ];
    for c in corners {
        d = d.min(dist_point_seg(c, a, b));
    }
    d
}

fn dist_point_rect(p: (f32, f32), r: (f32, f32, f32, f32)) -> f32 {
    let dx = (r.0 - p.0).max(p.0 - r.2).max(0.0);
    let dy = (r.1 - p.1).max(p.1 - r.3).max(0.0);
    (dx * dx + dy * dy).sqrt()
}

fn dist_point_seg(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let abx = b.0 - a.0;
    let aby = b.1 - a.1;
    let len2 = abx * abx + aby * aby;
    if len2 < 1e-8 {
        let dx = p.0 - a.0;
        let dy = p.1 - a.1;
        return (dx * dx + dy * dy).sqrt();
    }
    let t = (((p.0 - a.0) * abx + (p.1 - a.1) * aby) / len2).clamp(0.0, 1.0);
    let dx = p.0 - (a.0 + abx * t);
    let dy = p.1 - (a.1 + aby * t);
    (dx * dx + dy * dy).sqrt()
}

fn seg_hits_rect(a: (f32, f32), b: (f32, f32), r: (f32, f32, f32, f32)) -> bool {
    let (x0, y0) = a;
    let (x1, y1) = b;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0f32;
    let mut t1 = 1.0f32;
    let p = [-dx, dx, -dy, dy];
    let q = [x0 - r.0, r.2 - x0, y0 - r.1, r.3 - y0];
    for i in 0..4 {
        if p[i].abs() < 1e-8 {
            if q[i] < 0.0 {
                return false;
            }
            continue;
        }
        let t = q[i] / p[i];
        if p[i] < 0.0 {
            if t > t1 {
                return false;
            }
            if t > t0 {
                t0 = t;
            }
        } else if t < t0 {
            return false;
        } else if t < t1 {
            t1 = t;
        }
    }
    true
}

pub struct Caret {
    pub x: f32,
    pub y: f32,
    pub h: f32,
}

/// 插入点在文字末尾。空字符串时高度就是字号。
pub fn caret_at(gfx: &Gfx, at: (f32, f32), text: &str, size: f32) -> Caret {
    if text.is_empty() {
        return Caret {
            x: at.0,
            y: at.1,
            h: size.max(1.0),
        };
    }
    let Ok(layout) = text_layout(gfx, text, size) else {
        return Caret {
            x: at.0,
            y: at.1,
            h: size.max(1.0),
        };
    };
    let n = text.encode_utf16().count() as u32;
    let mut x = 0.0;
    let mut y = 0.0;
    let mut metrics = DWRITE_HIT_TEST_METRICS::default();
    let ok = unsafe { layout.HitTestTextPosition(n, true, &mut x, &mut y, &mut metrics) };
    if ok.is_err() {
        return Caret {
            x: at.0,
            y: at.1,
            h: size.max(1.0),
        };
    }
    Caret {
        x: at.0 + x,
        y: at.1 + y,
        h: metrics.height.max(1.0),
    }
}

pub fn draw(rt: &ID2D1RenderTarget, gfx: &Gfx, base: &Image, shapes: &[Shape]) {
    unsafe {
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }
    let Ok(flat) = stroke_style(&gfx.d2d, D2D1_CAP_STYLE_FLAT) else {
        eprintln!("[annot] stroke style failed");
        return;
    };
    let Ok(round) = stroke_style(&gfx.d2d, D2D1_CAP_STYLE_ROUND) else {
        eprintln!("[annot] stroke style failed");
        return;
    };
    for shape in shapes {
        if let Err(e) = draw_shape(rt, gfx, base, shape, &flat, &round) {
            eprintln!("[annot] draw failed: {e}");
        }
    }
}

fn stroke_style(factory: &ID2D1Factory, cap: D2D1_CAP_STYLE) -> Result<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: cap,
        endCap: cap,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    unsafe { factory.CreateStrokeStyle(&props, None) }
}

fn brush(rt: &ID2D1RenderTarget, rgb: u32) -> Result<ID2D1SolidColorBrush> {
    unsafe { rt.CreateSolidColorBrush(&gfx::hex(rgb, 1.0), None) }
}

fn draw_shape(
    rt: &ID2D1RenderTarget,
    gfx: &Gfx,
    base: &Image,
    shape: &Shape,
    flat: &ID2D1StrokeStyle,
    round: &ID2D1StrokeStyle,
) -> Result<()> {
    match shape {
        Shape::Rect { a, b, color, width } => {
            let rect = bounds(*a, *b);
            if rect.right - rect.left < 0.5 && rect.bottom - rect.top < 0.5 {
                return Ok(());
            }
            let brush = brush(rt, *color)?;
            unsafe {
                rt.DrawRectangle(&rect, &brush, *width, flat);
            }
        }
        Shape::Ellipse { a, b, color, width } => {
            let e = ellipse_of(*a, *b);
            if e.radiusX < 0.25 && e.radiusY < 0.25 {
                return Ok(());
            }
            let brush = brush(rt, *color)?;
            unsafe {
                rt.DrawEllipse(&e, &brush, *width, flat);
            }
        }
        Shape::Arrow {
            from,
            to,
            color,
            width,
        } => {
            draw_arrow(rt, &gfx.d2d, *from, *to, *color, *width, round)?;
        }
        Shape::Pen {
            points,
            color,
            width,
        } => {
            draw_pen(rt, &gfx.d2d, points, *color, *width, round)?;
        }
        Shape::Mosaic {
            points,
            cell,
            width,
        } => {
            draw_mosaic(rt, base, points, *cell, *width)?;
        }
        Shape::Text {
            at,
            text,
            color,
            size,
        } => {
            if text.is_empty() {
                return Ok(());
            }
            let layout = text_layout(gfx, text, *size)?;
            let brush = brush(rt, *color)?;
            unsafe {
                rt.DrawTextLayout(
                    Vector2 { X: at.0, Y: at.1 },
                    &layout,
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }
    }
    Ok(())
}

fn bounds(a: (f32, f32), b: (f32, f32)) -> D2D_RECT_F {
    gfx::rect_f(a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
}

fn ellipse_of(a: (f32, f32), b: (f32, f32)) -> D2D1_ELLIPSE {
    let left = a.0.min(b.0);
    let top = a.1.min(b.1);
    let right = a.0.max(b.0);
    let bottom = a.1.max(b.1);
    D2D1_ELLIPSE {
        point: Vector2 {
            X: (left + right) * 0.5,
            Y: (top + bottom) * 0.5,
        },
        radiusX: (right - left) * 0.5,
        radiusY: (bottom - top) * 0.5,
    }
}

fn draw_arrow(
    rt: &ID2D1RenderTarget,
    factory: &ID2D1Factory,
    from: (f32, f32),
    to: (f32, f32),
    color: u32,
    width: f32,
    style: &ID2D1StrokeStyle,
) -> Result<()> {
    let Some(g) = arrow_geometry(from, to, width) else {
        return Ok(());
    };
    let brush = brush(rt, color)?;
    let along =
        (g.line_end.0 - from.0) * (to.0 - from.0) + (g.line_end.1 - from.1) * (to.1 - from.1);
    if along > 0.0 {
        unsafe {
            rt.DrawLine(
                Vector2 {
                    X: from.0,
                    Y: from.1,
                },
                Vector2 {
                    X: g.line_end.0,
                    Y: g.line_end.1,
                },
                &brush,
                width,
                style,
            );
        }
    }
    let geo = unsafe { factory.CreatePathGeometry() }?;
    unsafe {
        let sink = geo.Open()?;
        sink.BeginFigure(
            Vector2 {
                X: g.tip.0,
                Y: g.tip.1,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddLine(Vector2 {
            X: g.base_left.0,
            Y: g.base_left.1,
        });
        sink.AddLine(Vector2 {
            X: g.base_right.0,
            Y: g.base_right.1,
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        rt.FillGeometry(&geo, &brush, None);
    }
    Ok(())
}

fn draw_pen(
    rt: &ID2D1RenderTarget,
    factory: &ID2D1Factory,
    points: &[(f32, f32)],
    color: u32,
    width: f32,
    style: &ID2D1StrokeStyle,
) -> Result<()> {
    let points = dedup_points(points);
    if points.is_empty() {
        return Ok(());
    }
    let brush = brush(rt, color)?;
    if points.len() == 1 {
        let r = (width * 0.5).max(0.5);
        unsafe {
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 {
                        X: points[0].0,
                        Y: points[0].1,
                    },
                    radiusX: r,
                    radiusY: r,
                },
                &brush,
            );
        }
        return Ok(());
    }
    if points.len() == 2 {
        unsafe {
            rt.DrawLine(
                Vector2 {
                    X: points[0].0,
                    Y: points[0].1,
                },
                Vector2 {
                    X: points[1].0,
                    Y: points[1].1,
                },
                &brush,
                width,
                style,
            );
        }
        return Ok(());
    }
    let geo = unsafe { factory.CreatePathGeometry() }?;
    unsafe {
        let sink = geo.Open()?;
        let v = |p: (f32, f32)| Vector2 { X: p.0, Y: p.1 };
        sink.BeginFigure(v(points[0]), D2D1_FIGURE_BEGIN_HOLLOW);
        let n = points.len();
        // 控制点是轨迹上的点，终点取下一段的中点，曲线从这些中点穿过去。
        for i in 1..n - 2 {
            let mid = (
                (points[i].0 + points[i + 1].0) * 0.5,
                (points[i].1 + points[i + 1].1) * 0.5,
            );
            sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                point1: v(points[i]),
                point2: v(mid),
            });
        }
        sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
            point1: v(points[n - 2]),
            point2: v(points[n - 1]),
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        rt.DrawGeometry(&geo, &brush, width, style);
    }
    Ok(())
}

fn draw_mosaic(
    rt: &ID2D1RenderTarget,
    base: &Image,
    points: &[(f32, f32)],
    cell: u32,
    width: f32,
) -> Result<()> {
    let standard = cell as f32 * 3.0;
    let cells = if width <= 0.0 || (width - standard).abs() < 0.01 {
        mosaic_cells(base.width, base.height, points, cell)
    } else {
        cells_under_stroke(base.width, base.height, points, cell, width)
    };
    for (col, row) in cells {
        let x0 = col * cell;
        let y0 = row * cell;
        let x1 = (x0 + cell).min(base.width);
        let y1 = (y0 + cell).min(base.height);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let color = average_rgb(base, x0, y0, x1, y1);
        let brush = brush(rt, color)?;
        let rect = gfx::rect_f(x0 as f32, y0 as f32, x1 as f32, y1 as f32);
        unsafe {
            rt.FillRectangle(&rect, &brush);
        }
    }
    Ok(())
}

fn average_rgb(img: &Image, x0: u32, y0: u32, x1: u32, y1: u32) -> u32 {
    let mut b = 0u32;
    let mut g = 0u32;
    let mut r = 0u32;
    let mut n = 0u32;
    for y in y0..y1 {
        let row = y * img.width;
        for x in x0..x1 {
            let i = ((row + x) * 4) as usize;
            b += u32::from(img.data[i]);
            g += u32::from(img.data[i + 1]);
            r += u32::from(img.data[i + 2]);
            n += 1;
        }
    }
    if n == 0 {
        return 0;
    }
    ((r / n) << 16) | ((g / n) << 8) | (b / n)
}

fn text_format(gfx: &Gfx, size: f32) -> Result<IDWriteTextFormat> {
    let format = gfx.format(UI_FONT, size.max(1.0), DWRITE_FONT_WEIGHT_NORMAL)?;
    unsafe {
        format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    }
    Ok(format)
}

fn text_layout(gfx: &Gfx, text: &str, size: f32) -> Result<IDWriteTextLayout> {
    let format = text_format(gfx, size)?;
    gfx.layout(text, &format, 100_000.0, 100_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
        let dx = a.0 - b.0;
        let dy = a.1 - b.1;
        (dx * dx + dy * dy).sqrt()
    }

    #[test]
    fn widths_follow_the_three_steps() {
        assert_eq!(stroke_width(0, 1.0), 2.0);
        assert_eq!(stroke_width(1, 1.0), 4.0);
        assert_eq!(stroke_width(2, 2.0), 12.0);
        assert_eq!(stroke_width(9, 1.0), 6.0);
        assert_eq!(text_size(0), 16.0);
        assert_eq!(text_size(1), 22.0);
        assert_eq!(text_size(2), 30.0);
        assert_eq!(mosaic_cell(0), 8);
        assert_eq!(mosaic_cell(1), 12);
        assert_eq!(mosaic_cell(2), 18);
    }

    #[test]
    fn shift_makes_a_square() {
        assert_eq!(constrain_square((0.0, 0.0), (30.0, 10.0)), (30.0, 30.0));
        assert_eq!(constrain_square((10.0, 10.0), (4.0, 16.0)), (4.0, 16.0));
        assert_eq!(constrain_square((0.0, 0.0), (-2.0, -9.0)), (-9.0, -9.0));
        assert_eq!(constrain_square((5.0, 5.0), (5.0, 5.0)), (5.0, 5.0));
        assert_eq!(constrain_square((0.0, 0.0), (0.0, -4.0)), (4.0, -4.0));
    }

    #[test]
    fn dedup_drops_adjacent_duplicates_only() {
        let pts = [(0.0, 0.0), (0.0, 0.0), (1.0, 1.0), (1.0, 1.0), (0.0, 0.0)];
        assert_eq!(dedup_points(&pts), vec![(0.0, 0.0), (1.0, 1.0), (0.0, 0.0)]);
        assert!(dedup_points(&[]).is_empty());
    }

    #[test]
    fn arrow_tip_sits_on_the_end_and_base_matches() {
        let g = arrow_geometry((0.0, 0.0), (100.0, 0.0), 4.0).unwrap();
        assert!(near(g.tip.0, 100.0) && near(g.tip.1, 0.0));
        let length = dist(g.tip, g.line_end);
        let base_w = dist(g.base_left, g.base_right);
        assert!(near(length, 16.0));
        assert!(near(base_w, 12.8));
        let mid = (
            (g.base_left.0 + g.base_right.0) * 0.5,
            (g.base_left.1 + g.base_right.1) * 0.5,
        );
        assert!(near(mid.0, g.line_end.0) && near(mid.1, g.line_end.1));
        assert!(near(g.line_end.0, 84.0) && near(g.line_end.1, 0.0));
        let bx = g.base_right.0 - g.base_left.0;
        let by = g.base_right.1 - g.base_left.1;
        assert!(near(bx, 0.0));
        assert!(near(by.abs(), 12.8));

        let g = arrow_geometry((0.0, 0.0), (30.0, 40.0), 5.0).unwrap();
        assert!(near(dist(g.tip, g.line_end), 20.0));
        assert!(near(g.tip.0, 30.0) && near(g.tip.1, 40.0));
        let dx = g.base_right.0 - g.base_left.0;
        let dy = g.base_right.1 - g.base_left.1;
        assert!(near(dist(g.base_left, g.base_right), 16.0));
        assert!(near(dx * 0.6 + dy * 0.8, 0.0));

        let g = arrow_geometry((0.0, 0.0), (0.0, 50.0), 1.0).unwrap();
        assert!(near(dist(g.tip, g.line_end), 10.0));
        assert!(near(g.tip.1, 50.0));
        assert!(arrow_geometry((1.0, 1.0), (1.0, 1.0), 4.0).is_none());
        assert!(arrow_too_short((0.0, 0.0), (3.9, 0.0)));
        assert!(!arrow_too_short((0.0, 0.0), (4.0, 0.0)));
    }

    #[test]
    fn mosaic_cells_follow_the_stroke() {
        let cells = mosaic_cells(24, 16, &[(4.0, 4.0)], 8);
        assert_eq!(cells, vec![(0, 0), (1, 0), (2, 0), (0, 1), (1, 1)]);
        let along = mosaic_cells(24, 8, &[(0.0, 4.0), (24.0, 4.0)], 8);
        assert_eq!(along, vec![(0, 0), (1, 0), (2, 0)]);
        assert!(mosaic_cells(24, 16, &[], 8).is_empty());
        assert!(mosaic_cells(24, 16, &[(4.0, 4.0)], 0).is_empty());
    }

    fn stripe_base() -> Image {
        let w = 480u32;
        let h = 280u32;
        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let (b, g, r) = match (x / 3) % 4 {
                    0 => (30, 30, 220),
                    1 => (30, 170, 40),
                    2 => (200, 160, 20),
                    _ => (180, 40, 190),
                };
                data[i] = b;
                data[i + 1] = g;
                data[i + 2] = r;
                data[i + 3] = 255;
            }
        }
        Image {
            width: w,
            height: h,
            data,
        }
    }

    fn sample_base() -> Image {
        let w = 760u32;
        let h = 440u32;
        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let checker = ((x / 36) + (y / 36)) % 2 == 0;
                let (b, g, r) = if (120..200).contains(&x) {
                    (40, 60, 210)
                } else if checker {
                    (230, 236, 244)
                } else {
                    (90, 150, 70)
                };
                data[i] = b;
                data[i + 1] = g;
                data[i + 2] = r;
                data[i + 3] = 255;
            }
        }
        Image {
            width: w,
            height: h,
            data,
        }
    }

    fn paint(base: &Image, shapes: &[Shape]) -> (u32, u32, Vec<u8>) {
        let gfx = Gfx::new().unwrap();
        let canvas = gfx::Canvas::new(&gfx, base.width as i32, base.height as i32, false).unwrap();
        unsafe { canvas.rt.BeginDraw() };
        canvas
            .draw_image(base.width, base.height, &base.data)
            .unwrap();
        draw(&canvas.rt, &gfx, base, shapes);
        unsafe { canvas.rt.EndDraw(None, None).unwrap() };
        let mut pixels = canvas.pixels().to_vec();
        for px in pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        (base.width, base.height, pixels)
    }

    /// 每种标注、每种颜色和三档粗细至少出现一次。cargo test --release annot_sheet -- --ignored
    #[test]
    #[ignore]
    fn annot_sheet() {
        let base = sample_base();
        let colors = [
            0xE53935, 0xFB8C00, 0xFDD835, 0x43A047, 0x1E88E5, 0x8E24AA, 0x212121, 0xFFFFFF,
        ];
        let widths = [2.0, 4.0, 6.0];
        let mut shapes = Vec::new();
        for (i, &color) in colors.iter().enumerate() {
            let w = widths[i % 3];
            let x = 24.0 + i as f32 * 90.0;
            shapes.push(Shape::Rect {
                a: (x, 24.0),
                b: (x + 64.0, 72.0),
                color,
                width: w,
            });
            shapes.push(Shape::Ellipse {
                a: (x, 96.0),
                b: (x + 64.0, 150.0),
                color,
                width: widths[(i + 1) % 3],
            });
            shapes.push(Shape::Arrow {
                from: (x, 200.0),
                to: (x + 70.0, 168.0),
                color,
                width: widths[(i + 2) % 3],
            });
        }
        shapes.push(Shape::Pen {
            points: vec![
                (40.0, 250.0),
                (80.0, 230.0),
                (120.0, 270.0),
                (180.0, 240.0),
                (230.0, 280.0),
                (300.0, 250.0),
            ],
            color: 0x1E88E5,
            width: 4.0,
        });
        shapes.push(Shape::Pen {
            points: vec![(330.0, 250.0)],
            color: 0xE53935,
            width: 6.0,
        });
        shapes.push(Shape::Text {
            at: (40.0, 310.0),
            text: "屏幕上的文字\n第二行中文".to_string(),
            color: 0x212121,
            size: 22.0,
        });
        shapes.push(Shape::Text {
            at: (280.0, 310.0),
            text: "大字".to_string(),
            color: 0xE53935,
            size: 30.0,
        });
        shapes.push(Shape::Text {
            at: (400.0, 320.0),
            text: "小字".to_string(),
            color: 0x43A047,
            size: 16.0,
        });
        let (w, h, pixels) = paint(&base, &shapes);
        let dir = gfx::tests::tmp_dir();
        gfx::tests::save_png(&dir.join("annot-shapes.png"), w, h, &pixels);

        // 细条纹的平均色和原图差得开，格子才看得出来。
        let stripes = stripe_base();
        let mosaic = vec![
            Shape::Mosaic {
                points: vec![(30.0, 40.0), (180.0, 80.0), (360.0, 36.0)],
                cell: 8,
                width: 24.0,
            },
            Shape::Mosaic {
                points: vec![(40.0, 150.0), (200.0, 210.0), (420.0, 160.0)],
                cell: 18,
                width: 54.0,
            },
        ];
        let (w, h, pixels) = paint(&stripes, &mosaic);
        gfx::tests::save_png(&dir.join("annot-mosaic.png"), w, h, &pixels);
    }
}
