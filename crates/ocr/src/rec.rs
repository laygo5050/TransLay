use std::sync::atomic::{AtomicBool, Ordering};

use crate::Image;
use crate::resize::{resize_rec, rotate_ccw};

pub(crate) struct Sample {
    pub index: usize,
    pub rect: [i32; 4],
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// 竖排的框转过 90° 再识别，识别结果里的位置对应的是 y，不能用来收左右边界
    pub rotated: bool,
}

/// 一批的输入宽：ceil(48 × max(min_width/48, 本批最大宽高比))。PaddleOCR 的 min_width 是 320。
pub(crate) fn batch_width(max_ratio: f64, min_width: u32) -> u32 {
    let ratio = max_ratio.max(f64::from(min_width) / 48.0);
    (48.0 * ratio).ceil().max(1.0) as u32
}

pub(crate) fn crop_rects(img: &Image<'_>, rects: &[[i32; 4]]) -> Vec<Sample> {
    let mut out = Vec::with_capacity(rects.len());
    let img_w = img.width as i32;
    let img_h = img.height as i32;
    for (index, &[rx0, ry0, rx1, ry1]) in rects.iter().enumerate() {
        let x0 = rx0.max(0);
        let y0 = ry0.max(0);
        let x1 = rx1.min(img_w);
        let y1 = ry1.min(img_h);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let rect = [x0, y0, x1, y1];
        let w = (x1 - x0) as u32;
        let h = (y1 - y0) as u32;
        let mut bgra = vec![0u8; w as usize * h as usize * 4];
        for row in 0..h {
            let src = (y0 as u32 + row) as usize * img.stride + x0 as usize * 4;
            let dst = row as usize * w as usize * 4;
            let n = w as usize * 4;
            bgra[dst..dst + n].copy_from_slice(&img.bgra[src..src + n]);
        }
        // 高 ≥ 宽 × 1.5 当成竖排，逆时针转 90°
        if u64::from(h) * 2 >= u64::from(w) * 3 {
            let (rotated, nw, nh) = rotate_ccw(&bgra, w, h);
            out.push(Sample {
                index,
                rect,
                bgra: rotated,
                width: nw,
                height: nh,
                rotated: true,
            });
        } else {
            out.push(Sample {
                index,
                rect,
                bgra,
                width: w,
                height: h,
                rotated: false,
            });
        }
    }
    out
}

pub(crate) fn whole_image(img: &Image<'_>) -> Sample {
    let w = img.width;
    let h = img.height;
    let bgra = if img.stride == w as usize * 4 {
        img.bgra.to_vec()
    } else {
        let mut packed = vec![0u8; w as usize * h as usize * 4];
        for y in 0..h as usize {
            let src = y * img.stride;
            let dst = y * w as usize * 4;
            let n = w as usize * 4;
            packed[dst..dst + n].copy_from_slice(&img.bgra[src..src + n]);
        }
        packed
    };
    Sample {
        index: 0,
        rect: [0, 0, w as i32, h as i32],
        bgra,
        width: w,
        height: h,
        rotated: false,
    }
}

/// 返回 NCHW 张量和这一批的宽度。右边补 0（归一化后的 0，即灰色），和 PaddleOCR 一样。
pub(crate) fn make_tensor(samples: &[Sample], min_width: u32) -> (Vec<f32>, u32) {
    let max_ratio = samples
        .iter()
        .map(|s| s.width as f64 / s.height as f64)
        .fold(0.0f64, f64::max);
    let width = batch_width(max_ratio, min_width);
    let n = samples.len();
    let mut data = vec![0.0f32; n * 3 * 48 * width as usize];
    for (i, sample) in samples.iter().enumerate() {
        let ratio = sample.width as f64 / sample.height as f64;
        let lw = ((48.0 * ratio).ceil() as u32).clamp(1, width);
        let resized = resize_rec(
            &sample.bgra,
            sample.width,
            sample.height,
            sample.width as usize * 4,
            lw,
            48,
        );
        for y in 0..48usize {
            for x in 0..lw as usize {
                let p = (y * lw as usize + x) * 4;
                let b = resized[p] as f32 / 255.0 * 2.0 - 1.0;
                let g = resized[p + 1] as f32 / 255.0 * 2.0 - 1.0;
                let r = resized[p + 2] as f32 / 255.0 * 2.0 - 1.0;
                data[((i * 3) * 48 + y) * width as usize + x] = b;
                data[((i * 3 + 1) * 48 + y) * width as usize + x] = g;
                data[((i * 3 + 2) * 48 + y) * width as usize + x] = r;
            }
        }
    }
    (data, width)
}

pub(crate) fn softmax(row: &mut [f32]) {
    let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0f32;
    for v in row.iter_mut() {
        *v = (*v - max).exp();
        sum += *v;
    }
    if sum > 0.0 {
        for v in row.iter_mut() {
            *v /= sum;
        }
    }
}

/// 一个时间步的 18385 个数加起来是否约等于 1。
pub(crate) fn is_probability(row: &[f32]) -> bool {
    let mut sum = 0.0f32;
    for &v in row {
        if v < -1.0e-3 {
            return false;
        }
        sum += v;
    }
    (sum - 1.0).abs() < 2.0e-2
}

static SOFTMAX_PRINTED: AtomicBool = AtomicBool::new(false);

fn report_softmax(already: bool) {
    if SOFTMAX_PRINTED.swap(true, Ordering::Relaxed) {
        return;
    }
    if already {
        eprintln!("ocr: 识别模型输出已带 softmax");
    } else {
        eprintln!("ocr: 识别模型输出未带 softmax，推理后自行计算");
    }
}

fn argmax(row: &[f32]) -> (usize, f32) {
    let mut best_i = 0usize;
    let mut best_p = row[0];
    for (i, &p) in row.iter().enumerate().skip(1) {
        if p > best_p {
            best_p = p;
            best_i = i;
        }
    }
    (best_i, best_p)
}

/// 行首行尾低于这个置信度的字符当成图标读出来的，去掉（"□ TransLay"、"8°main"）。
/// 正常文字的字符几乎都在 0.9 以上，图标读出来的多在 0.4–0.6。
const EDGE_LOW: f32 = 0.6;
/// 行首行尾单独成词的一个字符（后面或前面隔着空格），低于这个置信度也去掉：
/// 笔记本图标会被读成 "B"，置信度 0.82。真的单字母词（A、I）和编号一般在 0.95 以上。
const EDGE_SOLO: f32 = 0.9;
/// 每头最多去掉几个字符。再多就更可能是整行字都淡（艺术字、低对比度），一个都不去。
const EDGE_MAX: usize = 3;

/// 一行的解码结果。
pub(crate) struct Decoded {
    pub text: String,
    pub score: f32,
    /// 去掉了开头的图标字符时，剩下的文字从哪个时间步开始（可以是小数）
    pub cut_left: Option<f32>,
    /// 去掉了结尾的图标字符时，剩下的文字到哪个时间步结束
    pub cut_right: Option<f32>,
    /// 这一行的时间步总数
    pub steps: usize,
}

/// 一个输出字符：类别、置信度，以及它占的时间步（重复帧合并后的第一帧和最后一帧）。
struct Piece {
    class: usize,
    p: f32,
    t0: usize,
    t1: usize,
}

struct CtcAcc<'a> {
    dict: &'a [String],
    pieces: Vec<Piece>,
    prev: usize,
}

impl<'a> CtcAcc<'a> {
    fn new(dict: &'a [String]) -> Self {
        Self {
            dict,
            pieces: Vec::new(),
            prev: usize::MAX,
        }
    }

    fn push(&mut self, t: usize, best_i: usize, best_p: f32) {
        if best_i == self.prev {
            if best_i != 0
                && let Some(last) = self.pieces.last_mut()
            {
                last.t1 = t;
            }
            return;
        }
        self.prev = best_i;
        if best_i == 0 || best_i > self.dict.len() + 1 {
            return;
        }
        self.pieces.push(Piece {
            class: best_i,
            p: best_p,
            t0: t,
            t1: t,
        });
    }

    fn is_space(&self, piece: &Piece) -> bool {
        piece.class == self.dict.len() + 1
    }

    /// 在 `[lo, hi)` 里从一头去掉图标字符。`from_left` 时返回新的 lo，否则返回新的 hi。
    fn trim_from(&self, lo: usize, hi: usize, from_left: bool) -> usize {
        let at = |k: usize| if from_left { lo + k } else { hi - 1 - k };
        let n = hi - lo;
        let mut k = 0usize;
        let mut removed = 0usize;
        let mut keep = 0usize;
        let mut symbol = false;
        while k < n {
            let piece = &self.pieces[at(k)];
            if self.is_space(piece) {
                k += 1;
                continue;
            }
            let solo = k + 1 < n && self.is_space(&self.pieces[at(k + 1)]);
            if piece.p < EDGE_LOW || (solo && piece.p < EDGE_SOLO) {
                removed += 1;
                symbol |= !self.dict[piece.class - 1]
                    .chars()
                    .all(char::is_alphanumeric);
                k += 1;
                keep = k;
                continue;
            }
            break;
        }
        // 全去光了，或者去得太多：一个都不去
        if removed == 0 || removed > EDGE_MAX || k >= n {
            return if from_left { lo } else { hi };
        }
        // 紧贴着正文、本身又是字母数字的（"CoI 17" 末尾的 7）多半是真字，只是认得不太准。
        // 图标要么读出符号（"□"、"8°" 里的 "°"），要么和正文隔着空格（"B Local"）。
        let separated = k > keep;
        if !symbol && !separated {
            return if from_left { lo } else { hi };
        }
        if from_left { lo + keep } else { hi - keep }
    }

    fn finish(self, steps: usize) -> Decoded {
        let n = self.pieces.len();
        let lo = self.trim_from(0, n, true);
        let hi = self.trim_from(lo, n, false);
        // 被去掉的字符和剩下的第一个（最后一个）字符之间的中点
        let cut_left = (lo > 0).then(|| {
            let gone = &self.pieces[lo - 1];
            let first = self.pieces[lo..hi]
                .iter()
                .find(|p| !self.is_space(p))
                .unwrap_or(&self.pieces[lo]);
            (gone.t1 + 1 + first.t0) as f32 / 2.0
        });
        let cut_right = (hi < n).then(|| {
            let gone = &self.pieces[hi];
            let last = self.pieces[lo..hi]
                .iter()
                .rev()
                .find(|p| !self.is_space(p))
                .unwrap_or(&self.pieces[hi - 1]);
            (last.t1 + 1 + gone.t0) as f32 / 2.0
        });
        let kept = &self.pieces[lo..hi];
        let mut text = String::new();
        for piece in kept {
            if self.is_space(piece) {
                text.push(' ');
            } else {
                text.push_str(&self.dict[piece.class - 1]);
            }
        }
        let score = if kept.is_empty() {
            0.0
        } else {
            kept.iter().map(|p| p.p).sum::<f32>() / kept.len() as f32
        };
        Decoded {
            text: text.trim().to_string(),
            score,
            cut_left,
            cut_right,
            steps,
        }
    }
}

/// 下标 0 是空白，1..=dict.len() 是字典（从 1 数），dict.len()+1 是空格。
pub(crate) fn ctc_decode(probs: &[f32], classes: usize, dict: &[String]) -> Decoded {
    let steps = probs.len().checked_div(classes).unwrap_or(0);
    let mut acc = CtcAcc::new(dict);
    for t in 0..steps {
        let (best_i, best_p) = argmax(&probs[t * classes..(t + 1) * classes]);
        acc.push(t, best_i, best_p);
    }
    acc.finish(steps)
}

/// 输出还是 logits 时，每个时间步复制 `classes` 个数做 softmax，不整块复制。
fn ctc_decode_logits(logits: &[f32], classes: usize, dict: &[String], row: &mut [f32]) -> Decoded {
    let steps = logits.len().checked_div(classes).unwrap_or(0);
    let mut acc = CtcAcc::new(dict);
    for t in 0..steps {
        let src = &logits[t * classes..(t + 1) * classes];
        row.copy_from_slice(src);
        softmax(row);
        let (best_i, best_p) = argmax(row);
        acc.push(t, best_i, best_p);
    }
    acc.finish(steps)
}

pub(crate) fn decode_batch(
    data: &[f32],
    shape: &[i64],
    dict: &[String],
) -> crate::Result<Vec<Decoded>> {
    if shape.len() != 3 {
        return Err(crate::Error(format!("识别输出维度应为 3，实际 {shape:?}")));
    }
    let n = shape[0] as usize;
    let steps = shape[1] as usize;
    let classes = shape[2] as usize;
    if classes != dict.len() + 2 {
        return Err(crate::Error(format!(
            "识别类别数 {classes} 与字典 {} 行不匹配（应为字典行数 + 空白 + 空格）",
            dict.len()
        )));
    }
    if data.len() != n * steps * classes {
        return Err(crate::Error("识别输出长度与形状不符".into()));
    }
    let already = steps == 0 || is_probability(&data[..classes]);
    report_softmax(already);
    let mut out = Vec::with_capacity(n);
    if already {
        for i in 0..n {
            let start = i * steps * classes;
            out.push(ctc_decode(
                &data[start..start + steps * classes],
                classes,
                dict,
            ));
        }
    } else {
        let mut row = vec![0.0f32; classes];
        for i in 0..n {
            let start = i * steps * classes;
            out.push(ctc_decode_logits(
                &data[start..start + steps * classes],
                classes,
                dict,
                &mut row,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(classes: usize, idx: usize, p: f32) -> Vec<f32> {
        let rest = (1.0 - p) / (classes - 1) as f32;
        let mut r = vec![rest; classes];
        r[idx] = p;
        r
    }

    #[test]
    fn ctc_repeat_blank_space_and_confidence() {
        let dict = vec!["a".to_string(), "b".to_string()];
        let classes = 4; // 0 空白，1 a，2 b，3 空格
        let mut probs = Vec::new();
        probs.extend(row(classes, 0, 0.9)); // 空白
        probs.extend(row(classes, 1, 0.8)); // a
        probs.extend(row(classes, 1, 0.7)); // 重复 a，丢掉
        probs.extend(row(classes, 0, 0.95)); // 空白
        probs.extend(row(classes, 2, 0.6)); // b
        probs.extend(row(classes, 3, 0.5)); // 空格，末尾会被 trim
        let d = ctc_decode(&probs, classes, &dict);
        assert_eq!(d.text, "ab");
        assert!((d.score - (0.8 + 0.6 + 0.5) / 3.0).abs() < 1e-5);
        assert_eq!((d.cut_left, d.cut_right, d.steps), (None, None, 6));

        // 空白把两个 a 隔开，两个都留
        let mut probs = Vec::new();
        probs.extend(row(classes, 1, 0.7));
        probs.extend(row(classes, 0, 0.9));
        probs.extend(row(classes, 1, 0.65));
        let d = ctc_decode(&probs, classes, &dict);
        assert_eq!(d.text, "aa");
        assert!((d.score - (0.7 + 0.65) / 2.0).abs() < 1e-5);

        // 只有空白
        let probs = row(classes, 0, 0.99);
        let d = ctc_decode(&probs, classes, &dict);
        assert_eq!(d.text, "");
        assert_eq!(d.score, 0.0);

        // 首尾空格去掉，中间空格留着；置信度按去掉之前的步算
        let mut probs = Vec::new();
        probs.extend(row(classes, 3, 0.9));
        probs.extend(row(classes, 1, 0.95));
        probs.extend(row(classes, 3, 0.6));
        probs.extend(row(classes, 2, 0.95));
        probs.extend(row(classes, 3, 0.5));
        let d = ctc_decode(&probs, classes, &dict);
        assert_eq!(d.text, "a b");
        assert!((d.score - (0.9 + 0.95 + 0.6 + 0.95 + 0.5) / 5.0).abs() < 1e-5);
    }

    /// 0 空白，1 a，2 b，3 □（当图标），4 空格
    fn decode_steps(steps: &[(usize, f32)]) -> Decoded {
        let dict = vec!["a".to_string(), "b".to_string(), "□".to_string()];
        let mut probs = Vec::new();
        for &(idx, p) in steps {
            probs.extend(row(5, idx, p));
        }
        ctc_decode(&probs, 5, &dict)
    }

    #[test]
    fn edge_icons_are_trimmed() {
        // "□ ab"：开头低置信度的图标字符去掉，切点在图标最后一帧和 a 第一帧之间
        let d = decode_steps(&[
            (3, 0.42),
            (3, 0.42),
            (0, 0.9),
            (4, 0.9),
            (1, 0.99),
            (2, 0.99),
        ]);
        assert_eq!(d.text, "ab");
        assert_eq!(d.cut_left, Some((1 + 1 + 4) as f32 / 2.0));
        assert_eq!(d.cut_right, None);
        assert!((d.score - (0.9 + 0.99 + 0.99) / 3.0).abs() < 1e-5);

        // "□□ab"：紧贴着的两个低置信度字符
        let d = decode_steps(&[(3, 0.5), (0, 0.9), (3, 0.55), (1, 0.99), (2, 0.99)]);
        assert_eq!(d.text, "ab");

        // 单独成词、置信度不够高的一个字符（图标读成字母）：开头结尾都去
        let d = decode_steps(&[
            (2, 0.82),
            (4, 0.9),
            (1, 0.99),
            (1, 0.99),
            (0, 0.9),
            (1, 0.99),
            (4, 0.9),
            (3, 0.85),
        ]);
        assert_eq!(d.text, "aa");
        assert!(d.cut_left.is_some() && d.cut_right.is_some());

        // 置信度高的单字母词留着（"a b"）
        let d = decode_steps(&[(1, 0.97), (4, 0.9), (2, 0.99)]);
        assert_eq!(d.text, "a b");
        assert_eq!((d.cut_left, d.cut_right), (None, None));

        // 中间的低置信度字符不动
        let d = decode_steps(&[(1, 0.99), (3, 0.3), (2, 0.99)]);
        assert_eq!(d.text, "a□b");

        // 紧贴着正文的低置信度字母数字留着（"CoI 17" 末尾的 7）
        let d = decode_steps(&[(1, 0.99), (0, 0.9), (2, 0.99), (1, 0.55)]);
        assert_eq!(d.text, "aba");
        assert_eq!(d.cut_right, None);
    }

    #[test]
    fn edge_trim_gives_up_when_too_much() {
        // 整行都低：一个都不去
        let d = decode_steps(&[(1, 0.55), (0, 0.9), (2, 0.5)]);
        assert_eq!(d.text, "ab");
        assert_eq!((d.cut_left, d.cut_right), (None, None));

        // 开头连着 4 个低置信度字符：多半是淡的真字，不去
        let d = decode_steps(&[(1, 0.5), (2, 0.5), (1, 0.5), (2, 0.5), (1, 0.99), (2, 0.99)]);
        assert_eq!(d.text, "ababab");
        assert_eq!(d.cut_left, None);
    }

    #[test]
    fn softmax_when_values_are_logits() {
        let mut logits = [2.0f32, 0.0, 0.0];
        assert!(!is_probability(&logits));
        softmax(&mut logits);
        assert!(is_probability(&logits));
        assert!(logits[0] > logits[1] && logits[1] > 0.0);
        let probs = [0.2f32, 0.3, 0.5];
        assert!(is_probability(&probs));
    }

    #[test]
    fn tensor_channel_order_and_right_pad() {
        let sample = Sample {
            index: 0,
            rect: [0, 0, 1, 1],
            bgra: vec![255, 0, 128, 255],
            width: 1,
            height: 1,
            rotated: false,
        };
        let (data, width) = make_tensor(std::slice::from_ref(&sample), 320);
        assert_eq!(width, 320);
        let w = width as usize;
        assert!((data[0] - 1.0).abs() < 1e-4, "B 通道");
        assert!((data[48 * w] - (-1.0)).abs() < 1e-4, "G 通道");
        let expect_r = 128.0f32 / 255.0 * 2.0 - 1.0;
        assert!((data[2 * 48 * w] - expect_r).abs() < 1e-4, "R 通道");
        assert_eq!(data[w - 1], 0.0, "右边补归一化后的 0");
    }

    #[test]
    fn batch_width_is_at_least_320() {
        assert_eq!(batch_width(1.0, 320), 320);
        assert_eq!(batch_width(1.0, 0), 48);
        assert_eq!(batch_width(10.0, 320), 480);
    }

    #[test]
    fn vertical_crop_rotates_ccw() {
        // 1×3 的竖条：上中下。转完应变成从左到右。
        let mut bgra = Vec::new();
        for b in [1u8, 2, 3] {
            bgra.extend_from_slice(&[b, 0, 0, 255]);
        }
        let img = Image {
            width: 1,
            height: 3,
            stride: 4,
            bgra: &bgra,
        };
        let samples = crop_rects(&img, &[[0, 0, 1, 3]]);
        assert_eq!(samples.len(), 1);
        assert_eq!((samples[0].width, samples[0].height), (3, 1));
        assert_eq!(samples[0].bgra[0], 1);
        assert_eq!(samples[0].bgra[4], 2);
        assert_eq!(samples[0].bgra[8], 3);
        assert_eq!(samples[0].rect, [0, 0, 1, 3]);
        // 越界矩形应被夹紧，无效矩形跳过
        let clamped = crop_rects(&img, &[[-2, -1, 5, 2], [2, 0, 4, 2]]);
        assert_eq!(clamped.len(), 1);
        assert_eq!(clamped[0].rect, [0, 0, 1, 2]);
    }
}
