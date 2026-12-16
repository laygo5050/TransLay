/// 全角 ASCII 转半角，U+3000 转空格，再去掉所有空白。
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mapped = match ch {
            '\u{3000}' => ' ',
            c if ('\u{FF01}'..='\u{FF5E}').contains(&c) => {
                char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
            }
            c => c,
        };
        if !mapped.is_whitespace() {
            out.push(mapped);
        }
    }
    out
}

/// 先 `normalize`，再按 Unicode 字符算编辑距离，除以参考文本的字符数。
pub fn cer(reference: &str, hypothesis: &str) -> f64 {
    let reference: Vec<char> = normalize(reference).chars().collect();
    let hypothesis: Vec<char> = normalize(hypothesis).chars().collect();
    if reference.is_empty() {
        return if hypothesis.is_empty() { 0.0 } else { 1.0 };
    }
    levenshtein(&reference, &hypothesis) as f64 / reference.len() as f64
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_fullwidth_and_space() {
        // ＡＢＣ、全角空格、全角数字，以及普通空白
        assert_eq!(normalize("ＡＢＣ　１２"), "ABC12");
        assert_eq!(normalize("a b\tc\nd"), "abcd");
        assert_eq!(normalize("！＃"), "!#");
    }

    #[test]
    fn cer_counts_unicode_chars() {
        assert_eq!(cer("abc", "abc"), 0.0);
        assert!((cer("abc", "ab") - 1.0 / 3.0).abs() < 1e-9);
        assert!((cer("kitten", "sitting") - 0.5).abs() < 1e-9);
        // 空白和全角在比较前被抹平
        assert_eq!(cer("Ａ B", "AB"), 0.0);
        assert_eq!(cer("", ""), 0.0);
        assert_eq!(cer("", "a"), 1.0);
    }
}
