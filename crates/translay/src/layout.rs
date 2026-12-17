//! 把 OCR 行整理成要翻译的段落，并从截图里取背景色和文字颜色。
//!
//! 合并规则移植自 MiniTranslate 的 ocr-layout.mjs：同一行里被拆开的框先拼回去，
//! 上下两行要有"接着写"的迹象（下一行小写开头、上一行逗号或连字符结尾等）才并成一段，
//! 这样菜单项、按钮、标题不会被连成一句。坐标都是选区图片里的像素。

use crate::capture::Image;
use crate::para;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn center(&self) -> f32 {
        (self.left + self.right) as f32 / 2.0
    }

    pub fn middle(&self) -> f32 {
        (self.top + self.bottom) as f32 / 2.0
    }

    pub fn union(&self, o: &Rect) -> Rect {
        Rect::new(
            self.left.min(o.left),
            self.top.min(o.top),
            self.right.max(o.right),
            self.bottom.max(o.bottom),
        )
    }
}

/// R, G, B。
pub type Rgb = [u8; 3];

/// OCR 给的一个框。
pub struct Part<'a> {
    pub text: &'a str,
    /// x0, y0, x1, y1，右、下不含。
    pub rect: [i32; 4],
    /// 识别时去掉了框里的图标、左右收窄过（见 `ocr::Line::trimmed`），高度要按文字重新算
    pub trimmed: bool,
}

/// 一段要整体翻译、整体排版的文字。
#[derive(Clone, Debug)]
pub struct Block {
    pub source: String,
    /// 各行的位置（行首图标已去掉），从上到下。
    pub rows: Vec<Rect>,
    /// 各行的背景色，和 rows 一一对应。
    pub row_bg: Vec<Rgb>,
    pub bounds: Rect,
    pub fg: Rgb,
    /// 整段居中：选区里居中的标题，或按钮里居中的文字。
    pub center: bool,
    /// 粗体。
    pub bold: bool,
    /// 定字号用的行高（像素）：和同一张图里高度相近的行取中位数，单行的框高误差会被抹平。
    pub line_h: f32,
}

#[derive(Clone, Debug)]
struct Row {
    text: String,
    rect: Rect,
    bg: Rgb,
    /// 去掉了行首图标。这种框的高度是图标撑出来的，要按文字重新算。
    trimmed: bool,
}

/// 选区图片和 OCR 框 → 段落。只看图片、不改图片。
pub fn analyze(img: &Image, parts: &[Part<'_>]) -> Vec<Block> {
    if img.width == 0 || img.height == 0 {
        return Vec::new();
    }
    let (w, h) = (img.width as i32, img.height as i32);
    if std::env::var_os("TRANSLAY_LAYOUT_DEBUG").is_some() {
        for p in parts {
            eprintln!(
                "[layout] part {:?} {:?} trimmed {}",
                p.text, p.rect, p.trimmed
            );
        }
    }
    let rows: Vec<Row> = parts
        .iter()
        .filter_map(|p| {
            let text = p.text.trim();
            let r = Rect::new(
                p.rect[0].clamp(0, w),
                p.rect[1].clamp(0, h),
                p.rect[2].clamp(0, w),
                p.rect[3].clamp(0, h),
            );
            if text.is_empty() || r.width() <= 0 || r.height() <= 0 {
                return None;
            }
            let bg = sample_background(img, r);
            let r = if p.trimmed { snap_out(img, r, bg) } else { r };
            Some(Row {
                text: text.to_string(),
                rect: r,
                bg,
                trimmed: p.trimmed,
            })
        })
        .collect();
    // 先对每个框去掉行首图标，再按空隙合并同一排的框：图标被框进去时框和框之间看不出空隙，
    // 同一排隔着图标的几个标签（"□ TransLay  ▭ Local  ⑂ main"）会被拼成一句话去翻译
    let rows: Vec<Row> = rows
        .into_iter()
        .map(|row| trim_leading_icon(img, row))
        .filter(|row| !row.text.is_empty())
        .collect();
    let mut rows: Vec<Row> = cluster_rows(rows)
        .into_iter()
        .flat_map(|row| split_spaced(img, row))
        .collect();
    refit_trimmed(img, &mut rows);
    let groups = group_rows(&rows);
    let mut blocks: Vec<Block> = groups
        .into_iter()
        .map(|group| build_block(img, &rows, &group))
        .collect();
    let heights: Vec<i32> = rows.iter().map(|r| r.rect.height()).collect();
    for b in &mut blocks {
        b.line_h = peer_height(&heights, b.line_h);
    }
    assign_bold(img, &mut blocks);
    if std::env::var_os("TRANSLAY_LAYOUT_DEBUG").is_some() {
        for b in &blocks {
            let sw: Vec<String> = b
                .rows
                .iter()
                .zip(&b.row_bg)
                .map(|(r, bg)| format!("{:?}", stroke_width(img, *r, *bg)))
                .collect();
            eprintln!(
                "[layout] {:?} rows {:?} line_h {} bold {} center {} stroke {:?} fg {:?} bg {:?}",
                b.source, b.rows, b.line_h, b.bold, b.center, sw, b.fg, b.row_bg[0]
            );
        }
    }
    blocks
}

/// 去掉图标的行：只有被图标撑得比参照更高时，才把高度收成参照高度，上下以剩下文字的笔画为中心。
/// 参照先看同一排的其他框（同一排的标签字号一般一样，最矮的那个没被图标撑高，
/// "📁 TransLay  💻 Local  ⑂ main" 里 Local 的框高 19、另外两个被图标撑到 25），
/// 同一排没有别的框时看普通行（没去过图标的）的中位数。
/// 高度本来就不比参照高的保持原样。以前参考值不比本行矮时改走 `0.82 * 框高`，"Search" 会被缩到 17；
/// 现在只有既没有同排的框、也没有普通行时才这样缩。
fn refit_trimmed(img: &Image, rows: &mut [Row]) {
    let mut normal: Vec<i32> = rows
        .iter()
        .filter(|r| !r.trimmed)
        .map(|r| r.rect.height())
        .collect();
    normal.sort_unstable();
    let reference = normal.get(normal.len() / 2).copied();
    let rects: Vec<Rect> = rows.iter().map(|r| r.rect).collect();
    for (i, row) in rows.iter_mut().enumerate() {
        if !row.trimmed {
            continue;
        }
        let r = row.rect;
        let Some((top, bottom)) = ink_span_y(img, r, row.bg) else {
            continue;
        };
        let band = rects
            .iter()
            .enumerate()
            .filter(|&(j, o)| j != i && same_band(&r, o))
            .map(|(_, o)| o.height())
            .min();
        let h = match (band, reference) {
            (Some(n), _) | (None, Some(n)) => n.min(r.height()),
            (None, None) => (r.height() as f32 * 0.82).round() as i32,
        }
        .max(bottom - top + 2)
        .min(r.height());
        let mid = (top + bottom + 1) / 2;
        let new_top = (mid - h / 2).clamp(r.top, (r.bottom - h).max(r.top));
        row.rect.top = new_top;
        row.rect.bottom = (new_top + h).min(r.bottom);
    }
}

/// 两个框在同一排：竖直方向重叠超过矮的那个的一半，而且左右不重叠。
fn same_band(a: &Rect, b: &Rect) -> bool {
    let overlap = a.bottom.min(b.bottom) - a.top.max(b.top);
    overlap * 2 > a.height().min(b.height()) && (a.right <= b.left || b.right <= a.left)
}

/// 识别时收窄过的框，左右边界是按时间步估的，可能切在笔画中间（边界两侧的列都有墨迹）：
/// 往外挪到笔画外，免得擦原文时留下半个字母。落在空白里的不动。最多挪半个框高。
fn snap_out(img: &Image, r: Rect, bg: Rgb) -> Rect {
    let (w, h) = (img.width as i32, img.height as i32);
    let ink = |x: i32| {
        (0..w).contains(&x)
            && (r.top.max(0)..r.bottom.min(h)).any(|y| dist(pixel(img, x, y), bg) >= 60)
    };
    let reach = (r.height() / 2).max(1);
    let mut out = r;
    let lo = (r.left - reach).max(0);
    while out.left > lo && ink(out.left - 1) && ink(out.left) {
        out.left -= 1;
    }
    let hi = (r.right + reach).min(w);
    while out.right < hi && ink(out.right - 1) && ink(out.right) {
        out.right += 1;
    }
    out
}

/// 和 own 相差 18% 以内的行高取中位数。
fn peer_height(all: &[i32], own: f32) -> f32 {
    let mut peers: Vec<i32> = all
        .iter()
        .copied()
        .filter(|&h| (h as f32 - own).abs() <= own * 0.18)
        .collect();
    if peers.is_empty() {
        return own;
    }
    peers.sort_unstable();
    peers[peers.len() / 2] as f32
}

/// 有笔画的第一行和最后一行（含）。
fn ink_span_y(img: &Image, r: Rect, bg: Rgb) -> Option<(i32, i32)> {
    let ink = |y: i32| (r.left..r.right).any(|x| dist(pixel(img, x, y), bg) >= 60);
    let top = (r.top..r.bottom).find(|&y| ink(y))?;
    let bottom = (r.top..r.bottom).rev().find(|&y| ink(y))?;
    Some((top, bottom))
}

fn build_block(img: &Image, rows: &[Row], group: &[usize]) -> Block {
    let first = &rows[group[0]];
    let mut bounds = first.rect;
    let mut source = String::new();
    for &i in group {
        bounds = bounds.union(&rows[i].rect);
        source = para::join(&source, &rows[i].text);
    }
    let bg = first.bg;
    let fg = group
        .iter()
        .find_map(|&i| ink_color(img, rows[i].rect, rows[i].bg))
        .filter(|&c| dist(c, bg) >= 70)
        .unwrap_or_else(|| readable_on(bg));
    let half = img.width as f32 / 2.0;
    let center = group.iter().all(|&i| {
        let r = rows[i].rect;
        (r.center() - half).abs() < (r.height() as f32 * 0.7).max(img.width as f32 * 0.04)
    }) || (group.len() == 1 && boxed_center(img, first.rect, bg));
    let mut hs: Vec<i32> = group.iter().map(|&i| rows[i].rect.height()).collect();
    hs.sort_unstable();
    let line_h = hs[hs.len() / 2] as f32;
    Block {
        source,
        rows: group.iter().map(|&i| rows[i].rect).collect(),
        row_bg: group.iter().map(|&i| rows[i].bg).collect(),
        bounds,
        fg,
        center,
        bold: false,
        line_h,
    }
}

/// 一段的笔画宽度：各行取中位数。
fn block_stroke(img: &Image, b: &Block) -> Option<f32> {
    let mut strokes: Vec<f32> = b
        .rows
        .iter()
        .zip(&b.row_bg)
        .filter_map(|(r, bg)| stroke_width(img, *r, *bg))
        .collect();
    if strokes.is_empty() {
        return None;
    }
    strokes.sort_unstable_by(f32::total_cmp);
    Some(strokes[strokes.len() / 2])
}

/// 粗体：`stroke >= 0.1 * line_h`，并且（段落不少于 3 时）还要明显宽于这张图的中位笔画。
/// 小字号的常规体笔画大约 1.6 像素，单靠和行高的比值会被当成粗体。
fn assign_bold(img: &Image, blocks: &mut [Block]) {
    let strokes: Vec<Option<f32>> = blocks.iter().map(|b| block_stroke(img, b)).collect();
    let known: Vec<f32> = strokes.iter().flatten().copied().collect();
    let median = median_stroke(&known);
    let few = blocks.len() < 3;
    for (b, sw) in blocks.iter_mut().zip(strokes) {
        b.bold = sw.is_some_and(|sw| is_bold(sw, b.line_h, median, few));
    }
}

fn median_stroke(strokes: &[f32]) -> Option<f32> {
    if strokes.is_empty() {
        return None;
    }
    let mut known = strokes.to_vec();
    known.sort_unstable_by(f32::total_cmp);
    Some(known[known.len() / 2])
}

/// `few` 为真（段落少于 3）时只用行高那条。
fn is_bold(stroke: f32, line_h: f32, median: Option<f32>, few: bool) -> bool {
    let by_height = stroke >= 0.1 * line_h;
    let Some(median) = median else {
        return by_height;
    };
    if few {
        by_height
    } else {
        stroke >= (0.1 * line_h).max(1.3 * median)
    }
}

/// 文字在一个两边都有边界的小框里（按钮），并且左右留白差不多：算居中。
fn boxed_center(img: &Image, r: Rect, bg: Rgb) -> bool {
    let limit = r.height() * 3;
    let clear = |x: i32| (r.top..r.bottom).all(|y| dist(pixel(img, x, y), bg) <= 40);
    let room = |step: i32| -> Option<i32> {
        let mut x = if step < 0 { r.left - 1 } else { r.right };
        let mut n = 0;
        loop {
            if x < 0 || x >= img.width as i32 || n > limit {
                return None;
            }
            if !clear(x) {
                return Some(n);
            }
            x += step;
            n += 1;
        }
    };
    match (room(-1), room(1)) {
        (Some(l), Some(rr)) => (l - rr).abs() <= 3.max(l.max(rr) * 3 / 10),
        _ => false,
    }
}

/// 笔画宽度：沿几条水平线扫，每段笔画按深浅折算成宽度（抗锯齿的边算半个像素），
/// 取较窄的那四分之一：竖笔画最窄，横笔画会扫出很长的段，不能取中位数。
fn stroke_width(img: &Image, r: Rect, bg: Rgb) -> Option<f32> {
    let full = ink_contrast(img, r, bg)?;
    let mut runs: Vec<f32> = Vec::new();
    let step = (r.height() / 10).max(1) as usize;
    for y in (r.top + r.height() / 4..r.bottom - r.height() / 4).step_by(step) {
        let mut run = 0.0f32;
        for x in r.left..r.right {
            let d = dist(pixel(img, x, y), bg) as f32;
            if d >= 0.25 * full {
                run += (d / full).min(1.0);
            } else if run > 0.0 {
                runs.push(run);
                run = 0.0;
            }
        }
        if run > 0.0 {
            runs.push(run);
        }
    }
    if runs.len() < 8 {
        return None;
    }
    runs.sort_unstable_by(f32::total_cmp);
    Some(runs[runs.len() / 4])
}

/// 笔画中间和背景的差（取差得最多的 5% 像素的下限）。
fn ink_contrast(img: &Image, r: Rect, bg: Rgb) -> Option<f32> {
    let mut d: Vec<i32> = Vec::new();
    for y in r.top..r.bottom {
        for x in r.left..r.right {
            let v = dist(pixel(img, x, y), bg);
            if v >= 40 {
                d.push(v);
            }
        }
    }
    if d.len() < 8 {
        return None;
    }
    d.sort_unstable();
    Some(d[d.len() * 95 / 100] as f32)
}

/// 一行里词和词之间隔得很开（菜单栏、表头），而且隔开的段数正好等于词数：拆成一词一行。
fn split_spaced(img: &Image, row: Row) -> Vec<Row> {
    let words: Vec<&str> = row.text.split_whitespace().collect();
    if words.len() < 2 {
        return vec![row];
    }
    let r = row.rect;
    let h = r.height();
    let wide = (h as f32 * 0.45) as i32;
    let ink = |x: i32| (r.top..r.bottom).any(|y| dist(pixel(img, x, y), row.bg) >= 60);
    let mut segs: Vec<(i32, i32)> = Vec::new();
    let mut x = r.left;
    while x < r.right {
        if !ink(x) {
            x += 1;
            continue;
        }
        let start = x;
        let mut end = x;
        while x < r.right && x - end <= wide {
            if ink(x) {
                end = x;
            }
            x += 1;
        }
        segs.push((start, end + 1));
    }
    if segs.len() != words.len() {
        return vec![row];
    }
    let pad = (h / 6).max(1);
    let mut out = Vec::with_capacity(segs.len());
    for (i, (&(a, b), word)) in segs.iter().zip(&words).enumerate() {
        let left = if i == 0 {
            r.left
        } else {
            (a - pad).max(segs[i - 1].1)
        };
        let right = if i + 1 == segs.len() {
            r.right
        } else {
            (b + pad).min(segs[i + 1].0)
        };
        let rect = Rect::new(left, r.top, right, r.bottom);
        out.push(Row {
            text: (*word).to_string(),
            rect,
            // 拆开后再取一次。整行的背景是白的，胶囊标签（"Beta"）自己的底色会在擦除时被抹掉。
            bg: segment_background(img, rect),
            trimmed: row.trimmed,
        });
    }
    out
}

/// 同一条水平带里、挨得很近的框拼成一行（OCR 有时把一行拆成几段）。
fn cluster_rows(mut parts: Vec<Row>) -> Vec<Row> {
    parts.sort_by(|a, b| a.rect.middle().total_cmp(&b.rect.middle()));
    // 每条带记第一个框的位置，后面的框和它比
    let mut bands: Vec<(Rect, Vec<Row>)> = Vec::new();
    for part in parts {
        let found = bands.iter_mut().find(|(r, _)| {
            let h = r.height().max(part.rect.height()) as f32;
            (r.middle() - part.rect.middle()).abs() < h * 0.32
                && r.height().min(part.rect.height()) as f32 >= h * 0.55
        });
        match found {
            Some((_, members)) => members.push(part),
            None => bands.push((part.rect, vec![part])),
        }
    }
    let mut out = Vec::new();
    for (band, mut members) in bands {
        members.sort_by_key(|p| p.rect.left);
        let h = band.height() as f32;
        let mut cur: Option<Row> = None;
        for part in members {
            if let Some(row) = &mut cur {
                let gap = (part.rect.left - row.rect.right) as f32;
                let joins = gap <= h * 0.6
                    && gap >= -h * 0.45
                    && dist(row.bg, part.bg) < 42
                    && same_script(&row.text, &part.text)
                    && part.rect.width() as f32 >= 0.35 * part.rect.height() as f32;
                if joins {
                    row.rect = row.rect.union(&part.rect);
                    row.text = para::join(&row.text, &part.text);
                    row.trimmed |= part.trimmed;
                    continue;
                }
                out.push(cur.take().unwrap());
            }
            cur = Some(part);
        }
        out.extend(cur);
    }
    out.sort_by(|a, b| {
        a.rect
            .middle()
            .total_cmp(&b.rect.middle())
            .then(a.rect.left.cmp(&b.rect.left))
    });
    out
}

/// 行分组：从上往下，每行接到某个段落的最后一行后面，接不上就自成一段。
/// 往回看几个段落，分栏排版时左右两栏交错出现也能各自接上。
fn group_rows(rows: &[Row]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let target = groups
            .iter()
            .rev()
            .take(8)
            .position(|g| continues(&rows[*g.last().unwrap()], row));
        match target {
            Some(back) => {
                let n = groups.len();
                groups[n - 1 - back].push(i);
            }
            None => groups.push(vec![i]),
        }
    }
    groups
}

/// row 是不是 prev 那一段自动换行后的下一行。
fn continues(prev: &Row, row: &Row) -> bool {
    let (p, r) = (prev.rect, row.rect);
    let h = p.height().max(r.height()) as f32;
    let gap = (r.top - p.bottom) as f32;
    if gap < -0.28 * h || gap > 0.48 * h || (p.height().min(r.height()) as f32) < h * 0.7 {
        return false;
    }
    if dist(prev.bg, row.bg) >= 42 || !same_script(&prev.text, &row.text) {
        return false;
    }
    if para::ends_sentence(&prev.text) || starts_list_item(&row.text) {
        return false;
    }
    if ((p.left - r.left) as f32).abs() > 0.55 * h && (p.center() - r.center()).abs() > 0.55 * h {
        return false;
    }
    if (p.width() as f32) < h * 3.0 || (r.width() as f32) < h * 1.5 {
        return false;
    }
    // 要有接着写的迹象，相邻的菜单项、标题才不会被连起来
    let lower = row.text.chars().next().is_some_and(|c| c.is_lowercase());
    let open_end = prev.text.ends_with([',', '-', '，', '、']);
    let cjk = para::has_cjk(&prev.text) && para::has_cjk(&row.text) && p.width() as f32 >= 7.0 * h;
    // 写满一整行的长句，下一行即使大写开头（专有名词、I）也算接着写
    let full = p.width() as f32 >= 12.0 * h && p.right + (0.3 * h) as i32 >= r.right;
    lower || open_end || cjk || full
}

fn starts_list_item(text: &str) -> bool {
    if text.starts_with(is_list_marker) {
        return true;
    }
    // "1. "、"2) " 这种编号
    let digits = text.chars().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && {
        let rest = &text[digits..];
        rest.starts_with(". ") || rest.starts_with(") ")
    }
}

/// 一边有中日韩文字、另一边只有拉丁字母时算不同文字。
fn same_script(a: &str, b: &str) -> bool {
    let latin = |s: &str| {
        s.chars()
            .any(|c| c.is_alphabetic() && !para::is_cjk_letter(c))
    };
    let (ca, cb) = (para::has_cjk(a), para::has_cjk(b));
    !(ca && !cb && latin(b) || cb && !ca && latin(a))
}

/// 行首的图标：OCR 常把它认成一个字符（"Q Search"、"+ New"、"① Your library"），
/// 或者认成一串符号（"...More"）。文字上去掉它；图片上图标和文字之间有明显空隙时，
/// 把行的左边移到空隙后面，擦除和排字都不碰图标。
fn trim_leading_icon(img: &Image, mut row: Row) -> Row {
    let text = row.text.clone();
    // 开头一串符号（不含引号、括号、货币、列表符号这些正文里会有的）
    let symbols: usize = text
        .chars()
        .take_while(|&c| !c.is_alphanumeric() && !c.is_whitespace() && !is_text_opener(c))
        .map(char::len_utf8)
        .sum();
    let first_token = text.split_whitespace().next().unwrap_or("");
    let rest_after_token = text[first_token.len()..].trim_start();
    let single = first_token.chars().count() == 1 && !rest_after_token.is_empty();
    let gap = icon_gap(img, row.rect, row.bg);

    let cut = if symbols > 0 && symbols < text.len() {
        Some(symbols)
    } else if single {
        let c = first_token.chars().next().unwrap();
        // 英文里本来就有的单字母词（A、I）和数字，只在图片上确实隔开时才当图标
        if is_text_opener(c) {
            None
        } else if !c.is_ascii_alphanumeric() || gap.is_some() {
            Some(first_token.len())
        } else {
            None
        }
    } else {
        None
    };
    if let Some(cut) = cut {
        row.text = text[cut..].trim_start().to_string();
        if let Some(g) = gap {
            row.rect.left = g.text_left;
            row.trimmed = true;
        }
    } else if let Some(g) = gap
        && looks_like_icon(&g, &text)
    {
        // OCR 没把图标认成字，但框把它包进来了（书本、拼图这类图标）
        row.rect.left = g.text_left;
        row.trimmed = true;
    }
    row
}

/// 行首隔开的那一小块图形。
struct IconGap {
    width: i32,
    gap: i32,
    /// 后面文字开始的 x（略往左留一点）
    text_left: i32,
    /// 后面文字的笔画结束的 x
    text_right: i32,
    h: i32,
}

/// OCR 文字里没有对应字符时更严：空隙更大，而且这一块比文字的第一个词窄得多。
fn looks_like_icon(g: &IconGap, text: &str) -> bool {
    let chars = text.chars().count().max(1) as f32;
    let per_char = (g.text_right - g.text_left) as f32 / chars;
    let first_word = text
        .split_whitespace()
        .next()
        .map_or(1, |w| w.chars().count()) as f32;
    let h = g.h as f32;
    g.gap as f32 >= 0.4 * h
        && (g.width as f32) <= 1.3 * h
        && (g.width as f32) >= 0.4 * h
        && (g.width as f32) < 0.65 * first_word * per_char
}

/// 正文里会出现在开头的符号：引号、括号、货币、列表符号。这些不当图标去掉。
fn is_text_opener(c: char) -> bool {
    matches!(
        c,
        '"' | '\''
            | '('
            | '['
            | '{'
            | '“'
            | '‘'
            | '「'
            | '『'
            | '（'
            | '$'
            | '€'
            | '£'
            | '¥'
            | '#'
            | '@'
    ) || is_list_marker(c)
}

fn is_list_marker(c: char) -> bool {
    matches!(c, '-' | '–' | '—' | '•' | '●' | '▪' | '·' | '*')
}

/// 行最左边是不是一个和后面文字隔开的小图形。
fn icon_gap(img: &Image, r: Rect, bg: Rgb) -> Option<IconGap> {
    let h = r.height();
    if h < 6 || r.width() < h * 2 {
        return None;
    }
    // 框把图标包进来时会被撑高（书本图标那行框高 28，字只有十几个像素）。
    // 空隙按字高来量：0.35 * 框高会比图标和文字之间的真实空隙还宽，竖条之间的窄缝又接着被当成没断开。
    let gap_h = ink_span_y(img, r, bg)
        .map(|(t, b)| (b - t + 1).clamp(6, h))
        .unwrap_or(h);
    let y0 = r.top + h * 15 / 100;
    let y1 = r.bottom - h * 15 / 100;
    let ink = |x: i32| (y0..y1).any(|y| dist(pixel(img, x, y), bg) >= 60);
    let a = (r.left..r.right).find(|&x| ink(x))?;
    // 从图形开头往右找第一个够宽的空隙。图形内部的空隙（书本图标的几根竖条之间）比它窄。
    let need = (0.35 * gap_h as f32).ceil() as i32;
    let reach = a + (1.6 * h as f32) as i32;
    let mut b = a;
    let mut x = a + 1;
    loop {
        if x >= r.right || x > reach + need {
            return None;
        }
        if ink(x) {
            if x - b > need {
                break;
            }
            b = x;
        }
        x += 1;
    }
    if b > reach {
        return None;
    }
    let c = (b + 1..r.right).find(|&x| ink(x))?;
    let end = (c..r.right).rev().find(|&x| ink(x)).unwrap_or(c);
    let width = b - a + 1;
    let gap = c - b - 1;
    if width as f32 <= 1.6 * h as f32 && gap as f32 >= 0.35 * gap_h as f32 {
        Some(IconGap {
            width,
            gap,
            text_left: (c - (h / 12).max(1)).max(b + 1),
            text_right: end + 1,
            h,
        })
    } else {
        None
    }
}

/// 背景色：沿框的四条边取点，按颜色分组（每通道 16 级），取点数最多的那组的平均色。
/// 比逐通道取中位数稳：框的一条边压在按钮边框上时，不会把边框色混进来。
pub fn sample_background(img: &Image, r: Rect) -> Rgb {
    let mut samples: Vec<Rgb> = Vec::with_capacity(40);
    for i in 0..=12 {
        let x = r.left + (r.width() - 1).max(0) * i / 12;
        samples.push(pixel(img, x, r.top));
        samples.push(pixel(img, x, r.bottom - 1));
    }
    for i in 0..=4 {
        let y = r.top + (r.height() - 1).max(0) * i / 4;
        samples.push(pixel(img, r.left, y));
        samples.push(pixel(img, r.right - 1, y));
    }
    let key = |c: &Rgb| (c[0] >> 4, c[1] >> 4, c[2] >> 4);
    let best = samples
        .iter()
        .max_by_key(|c| samples.iter().filter(|o| key(o) == key(c)).count())
        .map(key)
        .unwrap_or_default();
    let members: Vec<&Rgb> = samples.iter().filter(|c| key(c) == best).collect();
    let n = members.len().max(1) as u32;
    [0, 1, 2].map(|i| (members.iter().map(|c| u32::from(c[i])).sum::<u32>() / n) as u8)
}

/// 文字颜色：和背景差得最多的那 30% 像素的平均色（笔画中间，不是抗锯齿的边）。
fn ink_color(img: &Image, r: Rect, bg: Rgb) -> Option<Rgb> {
    let mut ink: Vec<(i32, Rgb)> = Vec::new();
    let step = (r.height() / 24).max(1) as usize;
    for y in (r.top..r.bottom).step_by(step) {
        for x in (r.left..r.right).step_by(step) {
            let p = pixel(img, x, y);
            let d = dist(p, bg);
            if d >= 40 {
                ink.push((d, p));
            }
        }
    }
    if ink.len() < 8 {
        return None;
    }
    ink.sort_unstable_by_key(|&(d, _)| std::cmp::Reverse(d));
    let n = (ink.len() * 3 / 10).max(1);
    let mut sum = [0u32; 3];
    for (_, p) in &ink[..n] {
        for c in 0..3 {
            sum[c] += u32::from(p[c]);
        }
    }
    let fg = sum.map(|s| (s / n as u32) as u8);
    Some(neutralize_ink(bg, fg))
}

/// ClearType 的彩色边会被平均进文字色，灰黑字变成偏紫偏红。
/// 背景是中性色、文字本身也不饱和时，换成同亮度的灰。
fn neutralize_ink(bg: Rgb, fg: Rgb) -> Rgb {
    if channel_span(bg) < 12 && channel_span(fg) < 60 {
        let y = (luminance(fg) * 255.0).round().clamp(0.0, 255.0) as u8;
        [y, y, y]
    } else {
        fg
    }
}

fn channel_span(c: Rgb) -> u8 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

/// 拆开后的一段自己的背景。框边落在整行的底色上时，再看笔画周围一圈：
/// 那里如果是一块稍有差别的中性色（胶囊、标签），用那一块，擦除才不会把底色抹掉。
fn segment_background(img: &Image, rect: Rect) -> Rgb {
    let outer = sample_background(img, rect);
    let Some(ink) = ink_bounds(img, rect, outer) else {
        return outer;
    };
    let pad = (ink.height() / 4).clamp(2, 4);
    let inner = Rect::new(
        (ink.left - pad).max(rect.left),
        (ink.top - pad).max(rect.top),
        (ink.right + pad).min(rect.right),
        (ink.bottom + pad).min(rect.bottom),
    );
    if inner.width() < 4 || inner.height() < 4 {
        return outer;
    }
    let inner_bg = sample_background(img, inner);
    let d = dist(inner_bg, outer);
    if (8..48).contains(&d) && channel_span(inner_bg) < 24 {
        inner_bg
    } else {
        outer
    }
}

/// 和背景差得上的像素的外接框（右、下不含）。
fn ink_bounds(img: &Image, r: Rect, bg: Rgb) -> Option<Rect> {
    let mut left = r.right;
    let mut top = r.bottom;
    let mut right = r.left;
    let mut bottom = r.top;
    for y in r.top..r.bottom {
        for x in r.left..r.right {
            if dist(pixel(img, x, y), bg) >= 60 {
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    (right > left && bottom > top).then_some(Rect::new(left, top, right, bottom))
}

/// 认不出文字颜色时：浅底用近黑，深底用近白。
fn readable_on(bg: Rgb) -> Rgb {
    if luminance(bg) > 0.42 {
        [0x11, 0x18, 0x27]
    } else {
        [0xF8, 0xFA, 0xFC]
    }
}

fn luminance(c: Rgb) -> f32 {
    (0.2126 * f32::from(c[0]) + 0.7152 * f32::from(c[1]) + 0.0722 * f32::from(c[2])) / 255.0
}

/// 三个通道里差得最多的那个。
pub fn dist(a: Rgb, b: Rgb) -> i32 {
    (0..3)
        .map(|i| (i32::from(a[i]) - i32::from(b[i])).abs())
        .max()
        .unwrap_or(0)
}

/// (x, y) 处的颜色，坐标超出图片时取最近的边。
pub fn pixel(img: &Image, x: i32, y: i32) -> Rgb {
    let x = x.clamp(0, img.width as i32 - 1) as usize;
    let y = y.clamp(0, img.height as i32 - 1) as usize;
    let i = (y * img.width as usize + x) * 4;
    [img.data[i + 2], img.data[i + 1], img.data[i]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn white(w: u32, h: u32) -> Image {
        Image {
            width: w,
            height: h,
            data: vec![255; (w * h * 4) as usize],
        }
    }

    fn fill(img: &mut Image, r: Rect, c: Rgb) {
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                let i = (y as usize * img.width as usize + x as usize) * 4;
                img.data[i] = c[2];
                img.data[i + 1] = c[1];
                img.data[i + 2] = c[0];
            }
        }
    }

    fn part(text: &str, l: i32, t: i32, r: i32, b: i32) -> Part<'_> {
        Part {
            text,
            rect: [l, t, r, b],
            trimmed: false,
        }
    }

    fn sources(blocks: &[Block]) -> Vec<&str> {
        blocks.iter().map(|b| b.source.as_str()).collect()
    }

    #[test]
    fn menu_items_stay_apart() {
        // 截图里的侧边栏：行高 22，间距 12，每项各自一行。
        // 纯白图上没有图标的像素，"Q" 是不是图标看不出来，保留
        let img = white(300, 240);
        let parts = [
            part("+ New", 10, 10, 60, 32),
            part("Q Search", 10, 44, 90, 66),
            part("Projects Beta", 10, 78, 150, 100),
            part("Your library", 10, 112, 120, 134),
            part("Plugins", 10, 146, 85, 168),
            part("...More", 10, 180, 80, 202),
        ];
        let blocks = analyze(&img, &parts);
        assert_eq!(
            sources(&blocks),
            [
                "New",
                "Q Search",
                "Projects Beta",
                "Your library",
                "Plugins",
                "More"
            ]
        );
    }

    #[test]
    fn wrapped_paragraph_merges() {
        let img = white(600, 200);
        let parts = [
            part("Translation runs locally on your", 10, 10, 400, 32),
            part("computer, so nothing leaves your", 10, 36, 395, 58),
            part("device.", 10, 62, 80, 84),
            part("Settings", 10, 110, 100, 132),
        ];
        let blocks = analyze(&img, &parts);
        assert_eq!(
            sources(&blocks),
            [
                "Translation runs locally on your computer, so nothing leaves your device.",
                "Settings"
            ]
        );
        assert_eq!(blocks[0].rows.len(), 3);
        assert_eq!(blocks[0].bounds, Rect::new(10, 10, 400, 84));
    }

    #[test]
    fn sentence_end_and_capital_split() {
        let img = white(600, 200);
        let parts = [
            part("First paragraph ends here.", 10, 10, 300, 32),
            part("Second one starts", 10, 36, 250, 58),
        ];
        assert_eq!(analyze(&img, &parts).len(), 2);
    }

    #[test]
    fn long_full_line_merges_before_capital() {
        let img = white(800, 200);
        let parts = [
            part(
                "A long line of prose that fills the whole column and then",
                10,
                10,
                600,
                32,
            ),
            part("Microsoft decided to wrap it", 10, 36, 320, 58),
        ];
        assert_eq!(analyze(&img, &parts).len(), 1);
    }

    #[test]
    fn split_boxes_on_one_line_rejoin() {
        let img = white(600, 100);
        let parts = [
            part("Open the", 10, 10, 90, 32),
            part("settings page", 96, 11, 220, 32),
            part("Cancel", 400, 10, 470, 32),
        ];
        assert_eq!(
            sources(&analyze(&img, &parts)),
            ["Open the settings page", "Cancel"]
        );
    }

    #[test]
    fn columns_group_separately() {
        let img = white(800, 200);
        let parts = [
            part("Left column text that keeps", 10, 10, 330, 32),
            part("Right column text that keeps", 420, 10, 740, 32),
            part("going on the next line", 10, 36, 280, 58),
            part("going in its own column", 420, 36, 700, 58),
        ];
        assert_eq!(
            sources(&analyze(&img, &parts)),
            [
                "Left column text that keeps going on the next line",
                "Right column text that keeps going in its own column"
            ]
        );
    }

    #[test]
    fn icon_moves_row_left_edge() {
        // 图标 16 宽，空 10，再是文字
        let mut img = white(200, 40);
        fill(&mut img, Rect::new(12, 12, 28, 28), [60, 60, 60]);
        fill(&mut img, Rect::new(38, 14, 44, 27), [20, 20, 20]);
        fill(&mut img, Rect::new(48, 14, 54, 27), [20, 20, 20]);
        fill(&mut img, Rect::new(58, 14, 64, 27), [20, 20, 20]);
        let blocks = analyze(&img, &[part("Q Search", 10, 9, 70, 31)]);
        assert_eq!(blocks[0].source, "Search");
        assert!(
            (35..=38).contains(&blocks[0].rows[0].left),
            "{:?}",
            blocks[0].rows[0]
        );
        assert_eq!(blocks[0].fg, [20, 20, 20]);
    }

    #[test]
    fn single_letter_word_is_kept_without_gap() {
        let mut img = white(300, 40);
        fill(&mut img, Rect::new(12, 14, 18, 27), [0, 0, 0]);
        fill(&mut img, Rect::new(22, 14, 60, 27), [0, 0, 0]);
        let blocks = analyze(&img, &[part("A new file", 10, 9, 70, 31)]);
        assert_eq!(blocks[0].source, "A new file");
        assert_eq!(blocks[0].rows[0].left, 10);
    }

    #[test]
    fn colors_from_pixels() {
        let mut img = white(200, 40);
        fill(&mut img, Rect::new(0, 0, 200, 40), [30, 30, 30]);
        fill(&mut img, Rect::new(20, 14, 120, 26), [240, 240, 240]);
        let blocks = analyze(&img, &[part("Dark mode", 10, 8, 130, 32)]);
        assert_eq!(blocks[0].row_bg[0], [30, 30, 30]);
        assert_eq!(blocks[0].fg, [240, 240, 240]);
        // 没有笔画可取时按背景亮度选
        let img = white(200, 40);
        let blocks = analyze(&img, &[part("Ghost", 10, 8, 130, 32)]);
        assert_eq!(blocks[0].fg, [0x11, 0x18, 0x27]);
    }

    #[test]
    fn centered_label() {
        let img = white(200, 40);
        let blocks = analyze(&img, &[part("Submit", 70, 8, 130, 32)]);
        assert!(blocks[0].center);
        let blocks = analyze(&img, &[part("Submit", 5, 8, 65, 32)]);
        assert!(!blocks[0].center);
    }

    #[test]
    fn neutral_ink_becomes_gray_saturated_stays() {
        let mut img = white(80, 30);
        fill(&mut img, Rect::new(10, 8, 70, 22), [79, 56, 73]);
        let fg = analyze(&img, &[part("Hello", 8, 6, 72, 24)])[0].fg;
        let y = (luminance([79, 56, 73]) * 255.0).round() as u8;
        assert_eq!(fg, [y, y, y]);

        let mut img = white(80, 30);
        fill(&mut img, Rect::new(10, 8, 70, 22), [220, 30, 40]);
        let fg = analyze(&img, &[part("Hello", 8, 6, 72, 24)])[0].fg;
        assert_eq!(fg, [220, 30, 40]);
    }

    #[test]
    fn bold_uses_height_and_median() {
        // 段落少于 3：只看 0.1 * 行高。1.7/19 ≈ 0.089，不算粗体；2.3/19 算。
        assert!(!is_bold(1.7, 19.0, None, true));
        assert!(is_bold(2.3, 19.0, None, true));
        // 不少于 3 段：还要宽于中位笔画的 1.3 倍。中位 1.63，门槛约 2.12。
        let strokes = [1.29, 1.66, 1.63, 2.28, 1.56];
        let median = median_stroke(&strokes);
        assert!(!is_bold(1.66, 19.0, median, false));
        assert!(is_bold(2.28, 19.0, median, false));
    }

    #[test]
    fn trimmed_normal_row_is_not_shrunk() {
        // 同行高的普通行。去掉行首图标后不能再乘 0.82（那会得到 18）。
        let mut img = white(200, 120);
        fill(&mut img, Rect::new(12, 14, 60, 28), [20, 20, 20]);
        fill(&mut img, Rect::new(8, 44, 24, 58), [40, 40, 40]);
        fill(&mut img, Rect::new(36, 46, 80, 56), [20, 20, 20]);
        fill(&mut img, Rect::new(12, 84, 60, 98), [20, 20, 20]);
        let blocks = analyze(
            &img,
            &[
                part("Alpha", 10, 10, 80, 32),
                part("Q Search", 4, 40, 90, 62),
                part("Omega", 10, 80, 80, 102),
            ],
        );
        let search = blocks.iter().find(|b| b.source == "Search").unwrap();
        let h = search.rows[0].height();
        assert!(h >= 20, "height {h}, row {:?}", search.rows[0]);
    }

    #[test]
    fn vertical_bars_count_as_icon() {
        // 框高 32，字高约 18。图标是几根竖条，和文字之间只有 11 像素，
        // 按框高 0.35 来量（门槛 12）会认不出。
        let mut img = white(120, 40);
        for (x0, x1) in [(8, 11), (14, 16), (19, 22), (25, 28)] {
            fill(&mut img, Rect::new(x0, 8, x1, 26), [30, 30, 30]);
        }
        fill(&mut img, Rect::new(40, 12, 80, 24), [20, 20, 20]);
        let blocks = analyze(&img, &[part("① Title", 4, 2, 100, 34)]);
        assert_eq!(blocks[0].source, "Title");
        assert!(
            blocks[0].rows[0].left >= 34,
            "left {}",
            blocks[0].rows[0].left
        );
    }

    #[test]
    fn split_segment_keeps_chip_background() {
        let mut img = white(180, 40);
        fill(&mut img, Rect::new(8, 12, 40, 26), [20, 20, 20]);
        fill(&mut img, Rect::new(70, 6, 120, 34), [238, 238, 238]);
        fill(&mut img, Rect::new(82, 14, 108, 26), [30, 30, 30]);
        let blocks = analyze(&img, &[part("Projects Beta", 4, 4, 130, 36)]);
        assert_eq!(sources(&blocks), ["Projects", "Beta"]);
        let beta = blocks.iter().find(|b| b.source == "Beta").unwrap();
        let bg = beta.row_bg[0];
        assert!(
            dist(bg, [238, 238, 238]) < dist(bg, [255, 255, 255]),
            "{bg:?}"
        );
    }

    #[test]
    fn list_items_do_not_merge() {
        let img = white(600, 100);
        let parts = [
            part("- first item in the list goes", 10, 10, 330, 32),
            part("- second item in the list", 10, 36, 300, 58),
        ];
        assert_eq!(analyze(&img, &parts).len(), 2);
    }
}
