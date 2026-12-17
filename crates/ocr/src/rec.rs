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

// 图标（文件夹、电脑、分支、复选框、输入框里的光标）常被框进文字框，识别时被硬读成字符，
// 而且排在一行里时会把几个标签连成一句话（"□ TransLay 马 Local 8° main"）。
// 光靠置信度分不清：图标读出的 "°" 可以有 0.92，被光标压住的真字母 "T" 只有 0.40。
// 所以按词看，再结合字符本身：英文行里单独冒出来的汉字、单独的符号、不是 a/A/I 的单个字母。

/// 单独成词的一个字符低于这个置信度、又像图标（见 `icon_token`）时当图标；
/// 也是“清楚的字”的下限。分隔符（"/"、"|"、"+"）一般在 0.95 以上。
const SOLO_LOW: f32 = 0.9;
/// 单独成词的一个字母（a、A、I 以外）低于这个置信度时当图标：笔记本图标常读成 "B"，
/// 置信度能到 0.95；正文里单独的字母（"Plan B"、"3 x 4"）一般在 0.99 左右。
const SOLO_LETTER_LOW: f32 = 0.97;
/// 词头词尾粘着的、带符号的一串字符低于这个置信度时当图标（"8°main"、"|Type"）。
const ATTACHED_LOW: f32 = 0.6;
/// 词头词尾最多去掉几个字符，再多就更可能是整行字都淡，一个都不去。
const EDGE_MAX: usize = 3;

/// 一行里认出来的一段文字。行中间的图标会把一行拆成几段，各段算各自的框。
pub(crate) struct Segment {
    pub text: String,
    pub score: f32,
    /// 这一段从哪个时间步开始（可以是小数）；None 表示从行首开始
    pub left: Option<f32>,
    /// 这一段到哪个时间步结束；None 表示到行尾
    pub right: Option<f32>,
    /// 左（右）边界只是因为前（后）面有空格：可能是读成空格的图标，也可能只是框留的空白，
    /// 离框边够远才收（见 `segment_rect`）
    pub left_soft: bool,
    pub right_soft: bool,
}

/// 一行的解码结果。
pub(crate) struct Decoded {
    pub segments: Vec<Segment>,
    /// 这一行的时间步总数
    pub steps: usize,
}

impl Decoded {
    /// 测试用：所有段拼起来
    #[cfg(test)]
    fn text(&self) -> String {
        self.segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" | ")
    }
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

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF)
}

/// 正文里常见的标点和运算符：识别得再不确定也不当图标（`factory:`、`// skip`、`3200 × 2000`）。
/// 图标读出来的多是 □、°、® 这类正文里少见的符号。
fn text_punct(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '×' | '÷'
                | '·'
                | '•'
                | '–'
                | '—'
                | '…'
                | '‘'
                | '’'
                | '“'
                | '”'
                | '«'
                | '»'
                | '¥'
                | '€'
                | '£'
        )
        || matches!(c as u32, 0x3000..=0x303F | 0xFF01..=0xFF65)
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

    fn is_space(&self, i: usize) -> bool {
        self.pieces[i].class == self.dict.len() + 1
    }

    /// 字符本身；空格是 None
    fn ch(&self, i: usize) -> Option<char> {
        if self.is_space(i) {
            return None;
        }
        let s = &self.dict[self.pieces[i].class - 1];
        let mut it = s.chars();
        match (it.next(), it.next()) {
            (Some(c), None) => Some(c),
            // 字典里没有多字符的项；万一有，当成普通字母
            _ => Some('a'),
        }
    }

    /// 正文里少见的符号（见 `text_punct`）
    fn is_odd(&self, i: usize) -> bool {
        self.ch(i)
            .is_some_and(|c| !c.is_alphanumeric() && !text_punct(c))
    }

    /// 整个词（`[s, e)`，不含空格）是不是图标读出来的。
    fn icon_token(&self, s: usize, e: usize, latin_line: bool) -> bool {
        let n = e - s;
        let min_p = self.pieces[s..e].iter().map(|p| p.p).fold(1.0f32, f32::min);
        if n == 1 {
            let c = self.ch(s).unwrap_or('a');
            if c.is_ascii_alphabetic() {
                return min_p < SOLO_LETTER_LOW && !matches!(c, 'a' | 'A' | 'I');
            }
            return min_p < SOLO_LOW && (self.is_odd(s) || (latin_line && is_cjk(c)));
        }
        if min_p >= SOLO_LOW {
            return false;
        }
        // "8°" 这样的短串：带少见的符号、没有字母
        n <= EDGE_MAX
            && (s..e).any(|i| self.is_odd(i))
            && !(s..e).any(|i| self.ch(i).is_some_and(|c| c.is_alphabetic()))
    }

    /// 词头粘着的图标字符有几个（"8°main" 是 2，"|Type" 是 1）。
    fn attached_head(&self, s: usize, e: usize, first_token: bool) -> usize {
        // 输入框里的光标常被读成 l、I、|、1，紧挨着后面一个大写字母
        if first_token
            && e - s >= 3
            && self.pieces[s].p < SOLO_LOW
            && matches!(self.ch(s), Some('l' | 'I' | '|' | '1' | '!'))
            && self.ch(s + 1).is_some_and(|c| c.is_ascii_uppercase())
        {
            return 1;
        }
        let run = (s..e)
            .take_while(|&i| self.pieces[i].p < ATTACHED_LOW)
            .count();
        if self.attached_icon(s..s + run, s + run..e) {
            run
        } else {
            0
        }
    }

    /// 词尾粘着的图标字符有几个。
    fn attached_tail(&self, s: usize, e: usize) -> usize {
        let run = (s..e)
            .rev()
            .take_while(|&i| self.pieces[i].p < ATTACHED_LOW)
            .count();
        if self.attached_icon(e - run..e, s..e - run) {
            run
        } else {
            0
        }
    }

    /// 词头（词尾）一串置信度低的字符 `run` 是不是粘在词 `rest` 上的图标：
    /// 带少见的符号（"8°main"），或者至少两个、而词的其余部分都很清楚（"a18main"）。
    /// 只有一个、又是字母数字的不算（"CoI 17" 末尾的 7）。
    fn attached_icon(&self, run: std::ops::Range<usize>, rest: std::ops::Range<usize>) -> bool {
        let n = run.len();
        if n == 0 || n > EDGE_MAX || rest.is_empty() {
            return false;
        }
        let odd = run.clone().any(|i| self.is_odd(i));
        let clear_rest = rest.len() >= 2 && rest.clone().all(|i| self.pieces[i].p >= SOLO_LOW);
        odd || (n >= 2 && clear_rest)
    }

    fn finish(self, steps: usize) -> Decoded {
        let n = self.pieces.len();
        // 词：连续的非空格字符
        let mut tokens: Vec<(usize, usize)> = Vec::new();
        let mut i = 0;
        while i < n {
            if self.is_space(i) {
                i += 1;
                continue;
            }
            let s = i;
            while i < n && !self.is_space(i) {
                i += 1;
            }
            tokens.push((s, i));
        }
        // 英文行：有英文字母，而且除了单独成词的字，没有中日韩文字
        let has_latin = (0..n).any(|i| self.ch(i).is_some_and(|c| c.is_ascii_alphabetic()));
        let cjk_in_words = tokens
            .iter()
            .filter(|(s, e)| e - s > 1)
            .any(|&(s, e)| (s..e).any(|i| self.ch(i).is_some_and(is_cjk)));
        let latin_line = has_latin && !cjk_in_words;

        // 每个词留下的部分，以及前后有没有被去掉的东西（要在那里断开）
        let mut kept: Vec<Option<(usize, usize)>> = Vec::with_capacity(tokens.len());
        for (k, &(s, e)) in tokens.iter().enumerate() {
            if self.icon_token(s, e, latin_line) {
                kept.push(None);
                continue;
            }
            let head = self.attached_head(s, e, k == 0);
            let tail = self.attached_tail(s + head, e);
            kept.push(Some((s + head, e - tail)));
        }
        let whole = || Decoded {
            segments: vec![self.segment(0, n, None, None)],
            steps,
        };
        if kept.iter().all(Option::is_none) {
            // 全当成图标了：多半判断错了，原样留着
            return whole();
        }

        let mut segments = Vec::new();
        // 当前段：第一个和最后一个留下的字符，以及开头前面被去掉的最后一个字符
        let mut cur: Option<(usize, usize, Option<usize>)> = None;
        let mut last_removed: Option<usize> = None;
        for (&(s, e), keep) in tokens.iter().zip(&kept) {
            let Some((ks, ke)) = *keep else {
                if let Some((a, b, before)) = cur.take() {
                    segments.push(self.segment(a, b, before, Some(s)));
                }
                last_removed = Some(e - 1);
                continue;
            };
            if ks > s {
                // 词头有图标：在这里断开
                if let Some((a, b, before)) = cur.take() {
                    segments.push(self.segment(a, b, before, Some(s)));
                }
                last_removed = Some(ks - 1);
            }
            match &mut cur {
                Some((_, b, _)) => *b = ke,
                None => cur = Some((ks, ke, last_removed)),
            }
            if ke < e {
                // 词尾有图标：在这里断开
                if let Some((a, b, before)) = cur.take() {
                    segments.push(self.segment(a, b, before, Some(ke)));
                }
                last_removed = Some(e - 1);
            }
        }
        if let Some((a, b, before)) = cur.take() {
            segments.push(self.segment(a, b, before, None));
        }
        segments.retain(|seg| !seg.text.is_empty());
        if segments.is_empty() {
            return whole();
        }
        Decoded { segments, steps }
    }

    /// `[a, b)` 这些字符组成一段。`before` 是这段前面被去掉的最后一个字符，
    /// `after` 是这段后面被去掉的第一个字符，用来算这段的左右边界。
    fn segment(&self, a: usize, b: usize, before: Option<usize>, after: Option<usize>) -> Segment {
        let mut text = String::new();
        for i in a..b {
            match self.ch(i) {
                None => text.push(' '),
                Some(_) => text.push_str(&self.dict[self.pieces[i].class - 1]),
            }
        }
        let score = if b > a {
            self.pieces[a..b].iter().map(|p| p.p).sum::<f32>() / (b - a) as f32
        } else {
            0.0
        };
        let first = (a..b).find(|&i| !self.is_space(i));
        let last = (a..b).rev().find(|&i| !self.is_space(i));
        // 前后没去掉东西、但有空格的（图标读成了空格，"  TransLay"），也算一个边界
        let (left_soft, right_soft) = (before.is_none(), after.is_none());
        let before = before.or_else(|| first.filter(|&f| f > 0).map(|f| f - 1));
        let after = after.or_else(|| last.map(|l| l + 1).filter(|&l| l < self.pieces.len()));
        // 被去掉的字符和留下的第一个（最后一个）字符之间的中点
        let left = before
            .zip(first)
            .map(|(r, f)| (self.pieces[r].t1 + 1 + self.pieces[f].t0) as f32 / 2.0);
        let right = after
            .zip(last)
            .map(|(r, l)| (self.pieces[l].t1 + 1 + self.pieces[r].t0) as f32 / 2.0);
        Segment {
            text: text.trim().to_string(),
            score,
            left,
            right,
            left_soft,
            right_soft,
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
        probs.extend(row(classes, 3, 0.5)); // 空格，末尾会被 trim，不算进置信度
        let d = ctc_decode(&probs, classes, &dict);
        assert_eq!(d.text(), "ab");
        assert_eq!(d.steps, 6);
        let seg = &d.segments[0];
        assert!((seg.score - (0.8 + 0.6) / 2.0).abs() < 1e-5);
        // 末尾的空格也算框外：右边界收到 b（第 4 步）和空格（第 5 步）中间
        assert_eq!(
            (seg.left, seg.right),
            (None, Some((4 + 1 + 5) as f32 / 2.0))
        );

        // 空白把两个 a 隔开，两个都留
        let mut probs = Vec::new();
        probs.extend(row(classes, 1, 0.7));
        probs.extend(row(classes, 0, 0.9));
        probs.extend(row(classes, 1, 0.65));
        let d = ctc_decode(&probs, classes, &dict);
        assert_eq!(d.text(), "aa");
        assert!((d.segments[0].score - (0.7 + 0.65) / 2.0).abs() < 1e-5);

        // 只有空白
        let probs = row(classes, 0, 0.99);
        let d = ctc_decode(&probs, classes, &dict);
        assert_eq!(d.text(), "");
        assert_eq!(d.segments[0].score, 0.0);

        // 首尾空格去掉，中间空格留着；置信度按这一段自己的字（含中间空格）算
        let mut probs = Vec::new();
        probs.extend(row(classes, 3, 0.9));
        probs.extend(row(classes, 1, 0.99));
        probs.extend(row(classes, 3, 0.6));
        probs.extend(row(classes, 2, 0.99));
        probs.extend(row(classes, 3, 0.5));
        let d = ctc_decode(&probs, classes, &dict);
        assert_eq!(d.text(), "a b");
        assert!((d.segments[0].score - (0.99 + 0.6 + 0.99) / 3.0).abs() < 1e-5);
    }

    /// 按字符和置信度造一行：每个字符占一个时间步，后面跟一个空白步（第 k 个字符在第 2k 步）。
    fn decode_chars(chars: &[(&str, f32)]) -> Decoded {
        let mut dict: Vec<String> = Vec::new();
        for (c, _) in chars {
            if *c != " " && !dict.iter().any(|d| d == c) {
                dict.push((*c).to_string());
            }
        }
        let classes = dict.len() + 2;
        let mut probs = Vec::new();
        for &(c, p) in chars {
            let idx = if c == " " {
                classes - 1
            } else {
                dict.iter().position(|d| d == c).unwrap() + 1
            };
            probs.extend(row(classes, idx, p));
            probs.extend(row(classes, 0, 0.99));
        }
        ctc_decode(&probs, classes, &dict)
    }

    fn word(w: &str, p: f32) -> Vec<(&str, f32)> {
        w.char_indices()
            .map(|(i, c)| (&w[i..i + c.len_utf8()], p))
            .collect()
    }

    #[test]
    fn icons_between_labels_split_the_line() {
        // 整屏检测把一排标签框成一个框："□ TransLay 马 Local 8° main"
        let mut chars = vec![("□", 0.58), (" ", 0.88)];
        chars.extend(word("TransLay", 0.99));
        chars.extend([(" ", 0.9), ("马", 0.40), (" ", 0.94)]);
        chars.extend(word("Local", 0.99));
        chars.extend([(" ", 0.9), ("8", 0.68), ("°", 0.92), (" ", 0.48)]);
        chars.extend(word("main", 0.98));
        let d = decode_chars(&chars);
        assert_eq!(d.text(), "TransLay | Local | main");
        // 段的边界在去掉的图标和文字之间：□ 占第 0 步（到第 1 步为止），T 在第 4 步
        assert_eq!(d.segments[0].left, Some((1 + 4) as f32 / 2.0));
        assert!(d.segments[0].right.is_some());
        assert!(d.segments[1].left.is_some() && d.segments[1].right.is_some());
        assert_eq!(d.segments[2].right, None);
    }

    #[test]
    fn attached_icons_and_caret() {
        // 图标紧贴着词："8°main"
        let mut chars = vec![("8", 0.51), ("°", 0.55)];
        chars.extend(word("main", 0.99));
        assert_eq!(decode_chars(&chars).text(), "main");

        // 输入框里的光标读成 l，紧挨着大写字母
        let mut chars = vec![("l", 0.83), ("T", 0.40)];
        chars.extend(word("ype", 0.99));
        chars.extend([(" ", 0.5), ("/", 0.98), (" ", 0.66)]);
        chars.extend(word("for", 0.99));
        assert_eq!(decode_chars(&chars).text(), "Type / for");

        // 笔记本图标读成单独的 B
        let mut chars = vec![("B", 0.95), (" ", 0.82)];
        chars.extend(word("Local", 0.99));
        assert_eq!(decode_chars(&chars).text(), "Local");

        // 分支图标读成 a18，紧贴着 main
        let mut chars = vec![("a", 0.52), ("1", 0.49), ("8", 0.56)];
        chars.extend(word("main", 0.98));
        assert_eq!(decode_chars(&chars).text(), "main");
    }

    #[test]
    fn real_text_is_kept() {
        // 置信度高的单字母词和分隔符留着，不断开
        let mut chars = vec![("A", 0.8), (" ", 0.9)];
        chars.extend(word("dog", 0.99));
        chars.extend([(" ", 0.9), ("|", 0.96), (" ", 0.9)]);
        chars.extend(word("cat", 0.99));
        assert_eq!(decode_chars(&chars).text(), "A dog | cat");

        // a、I 置信度不高也留着
        let mut chars = vec![("I", 0.7), (" ", 0.9)];
        chars.extend(word("am", 0.99));
        assert_eq!(decode_chars(&chars).text(), "I am");

        // 常见标点和运算符置信度低也留着
        let mut chars = word("3200", 0.99);
        chars.extend([(" ", 0.9), ("×", 0.6), (" ", 0.9)]);
        chars.extend(word("2000", 0.99));
        assert_eq!(decode_chars(&chars).text(), "3200 × 2000");
        let mut chars = word("factory", 0.99);
        chars.push((":", 0.5));
        assert_eq!(decode_chars(&chars).text(), "factory:");
        let mut chars = vec![("/", 0.7), ("/", 0.7), (" ", 0.9)];
        chars.extend(word("skip", 0.99));
        assert_eq!(decode_chars(&chars).text(), "// skip");

        // 词中间的低置信度字符不动
        let chars = [("a", 0.99), ("□", 0.3), ("b", 0.99)];
        assert_eq!(decode_chars(&chars).text(), "a□b");

        // 紧贴着词、本身是字母数字的低置信度字符留着（"CoI 17" 末尾的 7）
        let chars = [("1", 0.99), ("7", 0.55)];
        assert_eq!(decode_chars(&chars).text(), "17");
        let mut chars = word("Plan", 0.99);
        chars.extend([(" ", 0.9), ("B", 0.99)]);
        assert_eq!(decode_chars(&chars).text(), "Plan B");
        // 词的其余部分也不清楚：不去
        let chars = [("a", 0.5), ("b", 0.5), ("c", 0.8), ("d", 0.99)];
        assert_eq!(decode_chars(&chars).text(), "abcd");

        // 中文行里单独的低置信度汉字不当图标
        let mut chars = word("识", 0.55);
        chars.push((" ", 0.9));
        chars.extend(word("表格", 0.99));
        assert_eq!(decode_chars(&chars).text(), "识 表格");

        // 整行都淡（没有符号）：不去
        let chars = [("a", 0.5), ("b", 0.5), ("c", 0.5), ("d", 0.5), ("e", 0.99)];
        assert_eq!(decode_chars(&chars).text(), "abcde");

        // 全是图标：原样留着
        let chars = [("□", 0.4)];
        assert_eq!(decode_chars(&chars).text(), "□");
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
