/// 面积平均缩小。输出按 BGRA 紧密排列。
pub(crate) fn resize_area(
    src: &[u8],
    sw: u32,
    sh: u32,
    stride: usize,
    dw: u32,
    dh: u32,
) -> Vec<u8> {
    if dw == 0 || dh == 0 {
        return Vec::new();
    }
    let mut dst = vec![0u8; dw as usize * dh as usize * 4];
    if sw == 0 || sh == 0 {
        return dst;
    }
    let sw_f = sw as f64;
    let sh_f = sh as f64;
    let dw_f = dw as f64;
    let dh_f = dh as f64;
    for dy in 0..dh {
        let y0 = dy as f64 * sh_f / dh_f;
        let y1 = (dy + 1) as f64 * sh_f / dh_f;
        let iy0 = y0.floor() as u32;
        let iy1 = (y1.ceil() as u32).min(sh);
        for dx in 0..dw {
            let x0 = dx as f64 * sw_f / dw_f;
            let x1 = (dx + 1) as f64 * sw_f / dw_f;
            let ix0 = x0.floor() as u32;
            let ix1 = (x1.ceil() as u32).min(sw);
            let mut acc = [0.0f64; 4];
            let mut weight = 0.0f64;
            for sy in iy0..iy1 {
                let y_cover = (sy as f64 + 1.0).min(y1) - (sy as f64).max(y0);
                if y_cover <= 0.0 {
                    continue;
                }
                let row = sy as usize * stride;
                for sx in ix0..ix1 {
                    let x_cover = (sx as f64 + 1.0).min(x1) - (sx as f64).max(x0);
                    if x_cover <= 0.0 {
                        continue;
                    }
                    let w = x_cover * y_cover;
                    let p = row + sx as usize * 4;
                    for c in 0..4 {
                        acc[c] += src[p + c] as f64 * w;
                    }
                    weight += w;
                }
            }
            let o = (dy as usize * dw as usize + dx as usize) * 4;
            if weight > 0.0 {
                for c in 0..4 {
                    dst[o + c] = (acc[c] / weight).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    dst
}

/// 双线性缩放，输出按 BGRA 紧密排列。
pub(crate) fn resize_bilinear(
    src: &[u8],
    sw: u32,
    sh: u32,
    stride: usize,
    dw: u32,
    dh: u32,
) -> Vec<u8> {
    if dw == 0 || dh == 0 {
        return Vec::new();
    }
    let mut dst = vec![0u8; dw as usize * dh as usize * 4];
    if sw == 0 || sh == 0 {
        return dst;
    }
    let sw_f = sw as f64;
    let sh_f = sh as f64;
    let x_scale = sw_f / dw as f64;
    let y_scale = sh_f / dh as f64;
    let x_max = (sw - 1) as f64;
    let y_max = (sh - 1) as f64;
    for dy in 0..dh {
        let sy = ((dy as f64 + 0.5) * y_scale - 0.5).clamp(0.0, y_max);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = (sy - y0 as f64) as f32;
        let row0 = y0 as usize * stride;
        let row1 = y1 as usize * stride;
        for dx in 0..dw {
            let sx = ((dx as f64 + 0.5) * x_scale - 0.5).clamp(0.0, x_max);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let tx = (sx - x0 as f64) as f32;
            let p00 = row0 + x0 as usize * 4;
            let p10 = row0 + x1 as usize * 4;
            let p01 = row1 + x0 as usize * 4;
            let p11 = row1 + x1 as usize * 4;
            let o = (dy as usize * dw as usize + dx as usize) * 4;
            for c in 0..4 {
                let v00 = src[p00 + c] as f32;
                let v10 = src[p10 + c] as f32;
                let v01 = src[p01 + c] as f32;
                let v11 = src[p11 + c] as f32;
                let top = v00 + (v10 - v00) * tx;
                let bot = v01 + (v11 - v01) * tx;
                dst[o + c] = (top + (bot - top) * ty).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    dst
}

/// 逆时针转 90°。上边转到左边，竖排文字转完从左往右读。
pub(crate) fn rotate_ccw(src: &[u8], w: u32, h: u32) -> (Vec<u8>, u32, u32) {
    let mut dst = vec![0u8; src.len().max(w as usize * h as usize * 4)];
    let nw = h;
    let nh = w;
    for y in 0..h {
        for x in 0..w {
            let dx = y;
            let dy = w - 1 - x;
            let s = (y * w + x) as usize * 4;
            let d = (dy * nw + dx) as usize * 4;
            dst[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    dst.truncate(nw as usize * nh as usize * 4);
    (dst, nw, nh)
}

/// 放大，或缩小不超过一半，用双线性；缩小超过一半用面积平均。
pub(crate) fn resize_rec(src: &[u8], sw: u32, sh: u32, stride: usize, dw: u32, dh: u32) -> Vec<u8> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return vec![0u8; dw as usize * dh as usize * 4];
    }
    let sx = dw as f64 / sw as f64;
    let sy = dh as f64 / sh as f64;
    if sx.min(sy) < 0.5 {
        resize_area(src, sw, sh, stride, dw, dh)
    } else {
        resize_bilinear(src, sw, sh, stride, dw, dh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut v = Vec::with_capacity(w as usize * h as usize * 4);
        for _ in 0..w * h {
            v.extend_from_slice(&px);
        }
        v
    }

    fn all_eq(buf: &[u8], px: [u8; 4]) -> bool {
        buf.as_chunks::<4>().0.iter().all(|p| *p == px)
    }

    #[test]
    fn area_solid_keeps_color_and_size() {
        let src = solid(4, 4, [10, 20, 30, 255]);
        let dst = resize_area(&src, 4, 4, 16, 2, 2);
        assert_eq!(dst.len(), 2 * 2 * 4);
        assert!(all_eq(&dst, [10, 20, 30, 255]));
    }

    #[test]
    fn area_averages_two_by_two() {
        // B 通道 0, 10, 20, 30，其余固定。缩成 1 像素应是平均。
        let mut src = vec![0u8; 16];
        src[0] = 0;
        src[4] = 10;
        src[8] = 20;
        src[12] = 30;
        for p in src.as_chunks_mut::<4>().0 {
            p[1] = 5;
            p[2] = 7;
            p[3] = 255;
        }
        let dst = resize_area(&src, 2, 2, 8, 1, 1);
        assert_eq!(dst.len(), 4);
        assert_eq!(dst[0], 15);
        assert_eq!(dst[1], 5);
        assert_eq!(dst[2], 7);
        assert_eq!(dst[3], 255);
    }

    #[test]
    fn bilinear_solid_keeps_color_and_size() {
        let src = solid(2, 2, [40, 50, 60, 255]);
        let dst = resize_bilinear(&src, 2, 2, 8, 5, 3);
        assert_eq!(dst.len(), 5 * 3 * 4);
        assert!(all_eq(&dst, [40, 50, 60, 255]));
    }

    #[test]
    fn rec_resize_picks_area_when_shrinking_past_half() {
        let src = solid(8, 8, [1, 2, 3, 255]);
        // 高 8 → 2，缩小到 1/4
        let dst = resize_rec(&src, 8, 8, 32, 2, 2);
        assert_eq!(dst.len(), 16);
        assert!(all_eq(&dst, [1, 2, 3, 255]));
    }
}
