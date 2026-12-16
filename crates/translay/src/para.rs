//! 把 OCR 行合并成段落，并判断一段文字要不要送去英译中。

/// 一行 OCR 结果。rect 是 x0, y0, x1, y1（像素，x1、y1 不含），和 ocr::Line 一样。
#[derive(Debug, Clone, Copy)]
pub struct LineBox<'a> {
    pub text: &'a str,
    pub rect: [i32; 4],
}

/// 把按阅读顺序排好的行合并成段落，返回每段的文字。
pub fn merge(lines: &[LineBox<'_>]) -> Vec<String> {
    struct Acc {
        text: String,
        last: String,
        rect: [i32; 4],
    }

    let mut out = Vec::new();
    let mut cur: Option<Acc> = None;
    for line in lines {
        let text = line.text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(prev) = &mut cur {
            if joins(prev.rect, &prev.last, line.rect) {
                prev.text = append(&prev.text, &prev.last, text);
                prev.last = text.to_string();
                prev.rect = line.rect;
            } else {
                out.push(std::mem::take(&mut prev.text));
                prev.last = text.to_string();
                prev.text.clone_from(&prev.last);
                prev.rect = line.rect;
            }
        } else {
            cur = Some(Acc {
                text: text.to_string(),
                last: text.to_string(),
                rect: line.rect,
            });
        }
    }
    if let Some(cur) = cur {
        out.push(cur.text);
    }
    out
}

/// 以中日韩文字为主、不该送去英译中的文字返回 true。
///
/// 比的是英文单词数和中日韩字数（一个汉字大致相当于一个英文单词），不是字母数：
/// 中文句子里夹着 `Win+Shift+A`、`Esc` 这样的词，按字母数会被当成英文。
pub fn skip_translation(text: &str) -> bool {
    let mut words = 0usize;
    let mut cjk = 0usize;
    let mut in_word = false;
    for c in text.chars() {
        let letter = c.is_ascii_alphabetic();
        if letter && !in_word {
            words += 1;
        }
        in_word = letter;
        if is_cjk_letter(c) {
            cjk += 1;
        }
    }
    words == 0 || cjk >= words
}

/// prev 是当前段落的最后一行。四个条件都满足才把 next 并进来。
fn joins(prev: [i32; 4], prev_text: &str, next: [i32; 4]) -> bool {
    let h1 = prev[3] - prev[1];
    let h2 = next[3] - next[1];
    if h1 <= 0 || h2 <= 0 {
        return false;
    }
    let (min_h, max_h) = if h1 < h2 { (h1, h2) } else { (h2, h1) };
    // max <= 1.4 * min，用整数比较避免 1.4 的二进制误差
    if i64::from(max_h) * 5 > i64::from(min_h) * 7 {
        return false;
    }
    let h = i64::from(min_h);
    let ny0 = i64::from(next[1]);
    let py0 = i64::from(prev[1]);
    let py1 = i64::from(prev[3]);
    // next 在 prev 下方，且间距不超过 0.8 倍行高
    if ny0 * 2 < py0 * 2 + h || (ny0 - py1) * 5 > h * 4 {
        return false;
    }
    if !(next[0] < prev[2] && prev[0] < next[2]) {
        return false;
    }
    !ends_sentence(prev_text)
}

fn append(para: &str, prev: &str, next: &str) -> String {
    debug_assert!(para.ends_with(prev));
    let mut out = String::with_capacity(para.len() + next.len() + 1);
    out.push_str(para);
    if hyphen_join(prev, next) {
        out.pop();
        out.push_str(next);
        return out;
    }
    if !cjk_glue(prev, next) {
        out.push(' ');
    }
    out.push_str(next);
    out
}

/// 行尾连字符是断词：去掉它，两行直接拼起来。
fn hyphen_join(prev: &str, next: &str) -> bool {
    let mut chars = prev.chars();
    if chars.next_back() != Some('-') {
        return false;
    }
    let Some(before) = chars.next_back() else {
        return false;
    };
    before.is_ascii_alphabetic() && matches!(next.chars().next(), Some(c) if c.is_ascii_lowercase())
}

fn cjk_glue(prev: &str, next: &str) -> bool {
    prev.chars().next_back().is_some_and(is_cjk_glue)
        || next.chars().next().is_some_and(is_cjk_glue)
}

fn ends_sentence(text: &str) -> bool {
    let stripped = text.trim_end_matches(|c: char| c.is_whitespace() || is_closer(c));
    stripped.chars().next_back().is_some_and(is_sentence_end)
}

fn is_closer(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | '\u{201D}' | '\u{2019}' | ')' | ']' | '」' | '』' | '）'
    )
}

fn is_sentence_end(c: char) -> bool {
    matches!(
        c,
        '.' | '!' | '?' | ';' | ':' | '。' | '！' | '？' | '；' | '：' | '…'
    )
}

/// 汉字、假名、谚文。全角标点不算。
fn is_cjk_letter(c: char) -> bool {
    matches!(
        c,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{1100}'..='\u{11FF}'
            | '\u{AC00}'..='\u{D7A3}'
            | '\u{FF66}'..='\u{FF9D}'
    )
}

/// 拼接时不另加空格：汉字、假名、谚文，或全角标点。
fn is_cjk_glue(c: char) -> bool {
    is_cjk_letter(c) || is_fullwidth_punct(c)
}

fn is_fullwidth_punct(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{303F}'
            | '\u{FF01}'..='\u{FF0F}'
            | '\u{FF1A}'..='\u{FF20}'
            | '\u{FF3B}'..='\u{FF40}'
            | '\u{FF5B}'..='\u{FF65}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x0: i32, y0: i32, x1: i32, y1: i32) -> LineBox<'_> {
        LineBox {
            text,
            rect: [x0, y0, x1, y1],
        }
    }

    #[test]
    fn similar_height_merges() {
        // 行高 20 和 24：24 <= 1.4 * 20
        let lines = [line("Hello", 0, 0, 120, 20), line("world", 0, 22, 120, 46)];
        assert_eq!(merge(&lines), vec!["Hello world".to_string()]);
    }

    #[test]
    fn different_height_splits() {
        // 标题 40、正文 20，其余条件都满足
        let lines = [
            line("Settings", 0, 0, 200, 40),
            line("Choose a folder", 0, 44, 200, 64),
        ];
        assert_eq!(
            merge(&lines),
            vec!["Settings".to_string(), "Choose a folder".to_string()]
        );
    }

    #[test]
    fn small_gap_merges() {
        let lines = [line("Hello", 0, 0, 80, 20), line("world", 0, 24, 80, 44)];
        assert_eq!(merge(&lines), vec!["Hello world".to_string()]);
    }

    #[test]
    fn same_line_save_cancel_does_not_merge() {
        // 同一行左右两个框，x 有重叠，只因不在下方而拆开
        let lines = [line("Save", 0, 10, 60, 30), line("Cancel", 40, 10, 130, 30)];
        assert_eq!(
            merge(&lines),
            vec!["Save".to_string(), "Cancel".to_string()]
        );
    }

    #[test]
    fn horizontal_overlap_merges() {
        let lines = [line("Hello", 0, 0, 100, 20), line("world", 40, 22, 150, 42)];
        assert_eq!(merge(&lines), vec!["Hello world".to_string()]);
    }

    #[test]
    fn disjoint_columns_split() {
        let lines = [
            line("Left column", 0, 0, 80, 20),
            line("Right column", 200, 22, 320, 42),
        ];
        assert_eq!(
            merge(&lines),
            vec!["Left column".to_string(), "Right column".to_string()]
        );
    }

    #[test]
    fn sentence_continues_merges() {
        let lines = [line("Hello", 0, 0, 80, 20), line("world", 0, 22, 80, 42)];
        assert_eq!(merge(&lines), vec!["Hello world".to_string()]);
    }

    #[test]
    fn sentence_end_splits() {
        let lines = [line("Hello.", 0, 0, 80, 20), line("World", 0, 22, 80, 42)];
        assert_eq!(
            merge(&lines),
            vec!["Hello.".to_string(), "World".to_string()]
        );
        // 句号外面的引号先剥掉，仍然算句末
        let quoted = [line("Hello.\"", 0, 0, 80, 20), line("World", 0, 22, 80, 42)];
        assert_eq!(merge(&quoted).len(), 2);
    }

    #[test]
    fn hyphen_joins_a_broken_word() {
        let lines = [line("trans-", 0, 0, 80, 20), line("late", 0, 22, 80, 42)];
        assert_eq!(merge(&lines), vec!["translate".to_string()]);
    }

    #[test]
    fn chinese_joins_without_space() {
        let lines = [line("你好", 0, 0, 40, 20), line("世界", 0, 22, 40, 42)];
        assert_eq!(merge(&lines), vec!["你好世界".to_string()]);
    }

    #[test]
    fn trims_and_skips_blank_lines() {
        let lines = [
            line("   ", 0, 0, 40, 16),
            line("  Hello ", 0, 20, 80, 40),
            line(" world  ", 0, 42, 80, 62),
        ];
        assert_eq!(merge(&lines), vec!["Hello world".to_string()]);
    }

    #[test]
    fn skip_translation_cases() {
        assert!(skip_translation("你好世界"));
        assert!(skip_translation("こんにちは"));
        assert!(skip_translation("2026.12"));
        assert!(!skip_translation("Hello"));
        assert!(skip_translation("打开文件 OK"));
        // 9 个汉字、4 个英文单词（字母有 12 个）：是中文句子
        assert!(skip_translation("快捷键是Win+Shift+A，按 Esc 取消截图。"));
        // 2 个汉字、4 个英文单词：是英文句子
        assert!(!skip_translation("The word 你好 means hello"));
    }
}
