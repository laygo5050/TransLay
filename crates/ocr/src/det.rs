use crate::Image;
use crate::resize::resize_area;

/// 检测模型用的 ImageNet 均值和方差。c = 0 是 B，不是 R。
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

pub(crate) struct DetInput {
    pub data: Vec<f32>,
    pub width: u32,
    pub height: u32,
    pub valid_w: u32,
    pub valid_h: u32,
    pub scale: f64,
}

pub(crate) struct DetBox {
    pub rect: [i32; 4],
}

pub(crate) struct Comp {
    pub x0: usize,
    pub y0: usize,
    /// 不含
    pub x1: usize,
    /// 不含
    pub y1: usize,
}

fn align32(v: u32) -> u32 {
    let v = v.max(32);
    v.div_ceil(32) * 32
}

pub(crate) fn det_scale(width: u32, height: u32, det_max_side: u32) -> f64 {
    let limit = if det_max_side == 0 {
        4000
    } else {
        det_max_side
    };
    let long = width.max(height);
    if long > limit {
        limit as f64 / long as f64
    } else {
        1.0
    }
}

fn norm_det(v: u8, channel: usize) -> f32 {
    (v as f32 / 255.0 - MEAN[channel]) / STD[channel]
}

fn pack(img: &Image<'_>) -> Vec<u8> {
    let w = img.width as usize;
    let h = img.height as usize;
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let src = y * img.stride;
        let dst = y * w * 4;
        out[dst..dst + w * 4].copy_from_slice(&img.bgra[src..src + w * 4]);
    }
    out
}

/// 按最长边限制缩放，再把右边和下边补到 32 的倍数。补的是边缘像素，不拉伸。
pub(crate) fn prepare(img: &Image<'_>, det_max_side: u32) -> DetInput {
    let scale = det_scale(img.width, img.height, det_max_side);
    let (valid_w, valid_h, resized) = if scale < 1.0 {
        let dw = ((img.width as f64 * scale).round() as u32).max(1);
        let dh = ((img.height as f64 * scale).round() as u32).max(1);
        let resized = resize_area(img.bgra, img.width, img.height, img.stride, dw, dh);
        (dw, dh, resized)
    } else if img.stride == img.width as usize * 4 {
        (img.width, img.height, img.bgra.to_vec())
    } else {
        (img.width, img.height, pack(img))
    };
    let pw = align32(valid_w);
    let ph = align32(valid_h);
    let plane = ph as usize * pw as usize;
    let mut data = vec![0.0f32; plane * 3];
    for y in 0..valid_h {
        for x in 0..valid_w {
            let s = (y * valid_w + x) as usize * 4;
            let b = norm_det(resized[s], 0);
            let g = norm_det(resized[s + 1], 1);
            let r = norm_det(resized[s + 2], 2);
            data[y as usize * pw as usize + x as usize] = b;
            data[plane + y as usize * pw as usize + x as usize] = g;
            data[plane * 2 + y as usize * pw as usize + x as usize] = r;
        }
    }
    // 右边复制最后一列
    if valid_w > 0 {
        for c in 0..3 {
            let base = plane * c;
            for y in 0..valid_h as usize {
                let row = base + y * pw as usize;
                let edge = data[row + valid_w as usize - 1];
                for x in valid_w as usize..pw as usize {
                    data[row + x] = edge;
                }
            }
        }
    }
    // 下边复制最后一行（含已经补好的右边）
    if valid_h > 0 {
        for c in 0..3 {
            let base = plane * c;
            let src = base + (valid_h as usize - 1) * pw as usize;
            for y in valid_h as usize..ph as usize {
                let dst = base + y * pw as usize;
                data.copy_within(src..src + pw as usize, dst);
            }
        }
    }
    DetInput {
        data,
        width: pw,
        height: ph,
        valid_w,
        valid_h,
        scale,
    }
}

/// 8 连通。显式栈，不递归。最多 `limit` 块。
pub(crate) fn components(mask: &[u8], w: usize, h: usize, limit: usize) -> Vec<Comp> {
    let mut seen = vec![0u8; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let start = y * w + x;
            if mask[start] == 0 || seen[start] != 0 {
                continue;
            }
            if out.len() >= limit {
                return out;
            }
            let mut x0 = x;
            let mut y0 = y;
            let mut x1 = x;
            let mut y1 = y;
            seen[start] = 1;
            stack.push((x, y));
            while let Some((cx, cy)) = stack.pop() {
                x0 = x0.min(cx);
                y0 = y0.min(cy);
                x1 = x1.max(cx);
                y1 = y1.max(cy);
                for dy in -1isize..=1 {
                    for dx in -1isize..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = cx as isize + dx;
                        let ny = cy as isize + dy;
                        if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                            continue;
                        }
                        let nx = nx as usize;
                        let ny = ny as usize;
                        let ni = ny * w + nx;
                        if mask[ni] == 1 && seen[ni] == 0 {
                            seen[ni] = 1;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            out.push(Comp {
                x0,
                y0,
                x1: x1 + 1,
                y1: y1 + 1,
            });
        }
    }
    out
}

/// d = w·h·ratio / (2·(w+h))，四边各扩 d。扩完最短边 < 5 则丢掉。
pub(crate) fn unclip_rect(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    ratio: f64,
) -> Option<(f64, f64, f64, f64)> {
    let w = x1 - x0;
    let h = y1 - y0;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let d = w * h * ratio / (2.0 * (w + h));
    let nw = w + 2.0 * d;
    let nh = h + 2.0 * d;
    if nw.min(nh) < 5.0 {
        return None;
    }
    Some((x0 - d, y0 - d, x1 + d, y1 + d))
}

fn same_line(a: [i32; 4], b: [i32; 4]) -> bool {
    let top = a[1].max(b[1]);
    let bot = a[3].min(b[3]);
    let overlap = (bot - top).max(0) as f32;
    let shorter = ((a[3] - a[1]) as f32).min((b[3] - b[1]) as f32);
    overlap > shorter * 0.5
}

/// 按垂直中心从上到下；和当前行最后一块重叠超过较矮者一半则同行，行内按 x0。
pub(crate) fn reading_order(mut boxes: Vec<DetBox>) -> Vec<DetBox> {
    boxes.sort_by(|a, b| {
        let ca = a.rect[1] + a.rect[3];
        let cb = b.rect[1] + b.rect[3];
        ca.cmp(&cb)
            .then(a.rect[1].cmp(&b.rect[1]))
            .then(a.rect[0].cmp(&b.rect[0]))
    });
    let mut lines: Vec<Vec<DetBox>> = Vec::new();
    for b in boxes {
        let same = lines
            .last()
            .is_some_and(|line| line.last().is_some_and(|last| same_line(last.rect, b.rect)));
        if same {
            // 上面已经确认当前行存在
            lines.last_mut().expect("行已存在").push(b);
        } else {
            lines.push(vec![b]);
        }
    }
    let mut out = Vec::new();
    for mut line in lines {
        line.sort_by_key(|b| b.rect[0]);
        out.extend(line);
    }
    out
}

pub(crate) struct PostParams {
    pub scale: f64,
    pub img_w: u32,
    pub img_h: u32,
    pub bin_thresh: f32,
    pub box_thresh: f32,
    pub unclip_ratio: f32,
}

pub(crate) fn postprocess(
    prob: &[f32],
    map_w: usize,
    valid_w: usize,
    valid_h: usize,
    params: &PostParams,
) -> Vec<DetBox> {
    if valid_w == 0 || valid_h == 0 || params.scale <= 0.0 {
        return Vec::new();
    }
    let mut mask = vec![0u8; valid_w * valid_h];
    for y in 0..valid_h {
        for x in 0..valid_w {
            if prob[y * map_w + x] > params.bin_thresh {
                mask[y * valid_w + x] = 1;
            }
        }
    }
    let comps = components(&mask, valid_w, valid_h, 1000);
    let mut boxes = Vec::new();
    for comp in comps {
        let bw = comp.x1 - comp.x0;
        let bh = comp.y1 - comp.y0;
        if bw.min(bh) < 3 {
            continue;
        }
        let mut sum = 0.0f64;
        for y in comp.y0..comp.y1 {
            for x in comp.x0..comp.x1 {
                sum += prob[y * map_w + x] as f64;
            }
        }
        let score = (sum / (bw * bh) as f64) as f32;
        if score < params.box_thresh {
            continue;
        }
        let Some((ex0, ey0, ex1, ey1)) = unclip_rect(
            comp.x0 as f64,
            comp.y0 as f64,
            comp.x1 as f64,
            comp.y1 as f64,
            params.unclip_ratio as f64,
        ) else {
            continue;
        };
        let x0 = (ex0 / params.scale).floor().clamp(0.0, params.img_w as f64) as i32;
        let y0 = (ey0 / params.scale).floor().clamp(0.0, params.img_h as f64) as i32;
        let x1 = (ex1 / params.scale).ceil().clamp(0.0, params.img_w as f64) as i32;
        let y1 = (ey1 / params.scale).ceil().clamp(0.0, params.img_h as f64) as i32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        boxes.push(DetBox {
            rect: [x0, y0, x1, y1],
        });
    }
    reading_order(boxes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(b: u8, g: u8, r: u8) -> [u8; 4] {
        [b, g, r, 255]
    }

    #[test]
    fn channel_order_and_replicate_pad() {
        // 3x2，每格颜色不同。补到 32x32，右边和下边应复制边缘，不能被拉长。
        let mut bgra = Vec::new();
        let colors = [
            px(10, 20, 30),
            px(40, 50, 60),
            px(70, 80, 90),
            px(11, 21, 31),
            px(41, 51, 61),
            px(71, 81, 91),
        ];
        for c in colors {
            bgra.extend_from_slice(&c);
        }
        let img = Image {
            width: 3,
            height: 2,
            stride: 12,
            bgra: &bgra,
        };
        let prep = prepare(&img, 960);
        assert_eq!(prep.scale, 1.0);
        assert_eq!((prep.valid_w, prep.valid_h), (3, 2));
        assert_eq!((prep.width, prep.height), (32, 32));
        let plane = 32 * 32;
        let at = |c: usize, x: u32, y: u32| prep.data[c * plane + y as usize * 32 + x as usize];
        let expect = |v: u8, c: usize| (v as f32 / 255.0 - MEAN[c]) / STD[c];
        // (0,0) 的 B/G/R 分别进通道 0/1/2
        assert!((at(0, 0, 0) - expect(10, 0)).abs() < 1e-5);
        assert!((at(1, 0, 0) - expect(20, 1)).abs() < 1e-5);
        assert!((at(2, 0, 0) - expect(30, 2)).abs() < 1e-5);
        // 右边复制 x=2，不是和旁边插值
        assert!((at(0, 3, 0) - expect(70, 0)).abs() < 1e-5);
        assert!((at(0, 31, 0) - at(0, 2, 0)).abs() < 1e-6);
        // 下边复制 y=1，右下角复制 (2,1)
        assert!((at(0, 2, 2) - expect(71, 0)).abs() < 1e-5);
        assert!((at(1, 5, 10) - expect(81, 1)).abs() < 1e-5);
        assert!((at(2, 8, 20) - expect(91, 2)).abs() < 1e-5);
    }

    #[test]
    fn scale_does_not_upscale_and_limit_zero_is_4000() {
        let bgra = vec![0u8; 40 * 10 * 4];
        let img = Image {
            width: 40,
            height: 10,
            stride: 160,
            bgra: &bgra,
        };
        let same = prepare(&img, 40);
        assert_eq!(same.scale, 1.0);
        assert_eq!((same.valid_w, same.valid_h), (40, 10));
        assert_eq!((same.width, same.height), (64, 32));
        let capped = prepare(&img, 0);
        assert_eq!(capped.scale, 1.0);
        let solid = vec![255u8; 100 * 40 * 4];
        let big = Image {
            width: 100,
            height: 40,
            stride: 400,
            bgra: &solid,
        };
        let shrunk = prepare(&big, 50);
        assert!((shrunk.scale - 0.5).abs() < 1e-9);
        assert_eq!((shrunk.valid_w, shrunk.valid_h), (50, 20));
        assert_eq!((shrunk.width, shrunk.height), (64, 32));
    }

    fn mask_from(w: usize, h: usize, pts: &[(usize, usize)]) -> Vec<u8> {
        let mut m = vec![0u8; w * h];
        for &(x, y) in pts {
            m[y * w + x] = 1;
        }
        m
    }

    #[test]
    fn components_separate_l_and_edge() {
        let two = mask_from(6, 6, &[(0, 0), (1, 0), (0, 1), (4, 4), (5, 5)]);
        let comps = components(&two, 6, 6, 1000);
        assert_eq!(comps.len(), 2);
        assert_eq!(
            (comps[0].x0, comps[0].y0, comps[0].x1, comps[0].y1),
            (0, 0, 2, 2)
        );
        // (4,4) 和 (5,5) 只斜着挨着，8 连通算一块，并且贴边
        assert_eq!(
            (comps[1].x0, comps[1].y0, comps[1].x1, comps[1].y1),
            (4, 4, 6, 6)
        );

        let l = mask_from(4, 4, &[(0, 0), (0, 1), (0, 2), (1, 2), (2, 2)]);
        let comps = components(&l, 4, 4, 1000);
        assert_eq!(comps.len(), 1);
        assert_eq!(
            (comps[0].x0, comps[0].y0, comps[0].x1, comps[0].y1),
            (0, 0, 3, 3)
        );
    }

    #[test]
    fn unclip_formula_and_min_side() {
        let (x0, y0, x1, y1) = unclip_rect(0.0, 0.0, 10.0, 10.0, 1.5).unwrap();
        assert!((x0 + 3.75).abs() < 1e-6);
        assert!((y0 + 3.75).abs() < 1e-6);
        assert!((x1 - 13.75).abs() < 1e-6);
        assert!((y1 - 13.75).abs() < 1e-6);
        // w=h=3，ratio=1：d=0.75，扩完边长 4.5 < 5
        assert!(unclip_rect(0.0, 0.0, 3.0, 3.0, 1.0).is_none());
    }

    #[test]
    fn reading_order_rows() {
        let boxes = vec![
            DetBox {
                rect: [12, 1, 20, 11],
            },
            DetBox {
                rect: [0, 30, 10, 40],
            },
            DetBox {
                rect: [0, 0, 10, 10],
            },
        ];
        let ordered = reading_order(boxes);
        assert_eq!(ordered[0].rect, [0, 0, 10, 10]);
        assert_eq!(ordered[1].rect, [12, 1, 20, 11]);
        assert_eq!(ordered[2].rect, [0, 30, 10, 40]);

        // 略有高低，垂直重叠超过较矮者的一半
        let staggered = vec![
            DetBox {
                rect: [15, 6, 25, 22],
            },
            DetBox {
                rect: [0, 0, 10, 20],
            },
        ];
        let ordered = reading_order(staggered);
        assert_eq!(ordered[0].rect[0], 0);
        assert_eq!(ordered[1].rect[0], 15);

        // 重叠只有 2，较矮高度 10，一半是 5，应分成两行
        let split = vec![
            DetBox {
                rect: [0, 8, 10, 18],
            },
            DetBox {
                rect: [0, 0, 10, 10],
            },
        ];
        let ordered = reading_order(split);
        assert_eq!(ordered[0].rect, [0, 0, 10, 10]);
        assert_eq!(ordered[1].rect, [0, 8, 10, 18]);
    }

    fn params(scale: f64, img_w: u32, img_h: u32) -> PostParams {
        PostParams {
            scale,
            img_w,
            img_h,
            bin_thresh: 0.3,
            box_thresh: 0.6,
            unclip_ratio: 1.5,
        }
    }

    #[test]
    fn postprocess_maps_back_to_source() {
        let mut prob = vec![0.0f32; 32 * 32];
        for y in 4..8 {
            for x in 2..12 {
                prob[y * 32 + x] = 1.0;
            }
        }
        let boxes = postprocess(&prob, 32, 32, 32, &params(1.0, 32, 32));
        assert_eq!(boxes.len(), 1);
        // d = 40*1.5/(2*14) = 15/7
        assert_eq!(boxes[0].rect, [0, 1, 15, 11]);

        let boxes = postprocess(&prob, 32, 32, 32, &params(0.5, 40, 40));
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].rect, [0, 3, 29, 21]);
    }
}
