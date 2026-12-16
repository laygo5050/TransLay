//! 段落文字的拼接，以及判断一段文字要不要送去英译中。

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

/// 把两行文字拼起来。行尾连字符断开的单词直接接上；中日韩文字和全角标点旁边不加空格；
/// 下一行以标点开头或上一行以左括号、左引号结尾时也不加空格。
pub fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    let mut out = String::with_capacity(a.len() + b.len() + 1);
    out.push_str(a);
    if hyphen_join(a, b) {
        out.pop();
        out.push_str(b);
        return out;
    }
    let tight = cjk_glue(a, b)
        || b.starts_with(['.', ',', '!', '?', ';', ':', ')'])
        || a.ends_with(['(', '\u{201C}']);
    if !tight {
        out.push(' ');
    }
    out.push_str(b);
    out
}

/// 有没有中日韩文字。
pub fn has_cjk(text: &str) -> bool {
    text.chars().any(is_cjk_letter)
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

pub fn ends_sentence(text: &str) -> bool {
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
    matches!(c, '.' | '!' | '?' | ':' | '。' | '！' | '？' | '：')
}

/// 汉字、假名、谚文。全角标点不算。
pub fn is_cjk_letter(c: char) -> bool {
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

    #[test]
    fn join_cases() {
        assert_eq!(join("Hello", "world"), "Hello world");
        assert_eq!(join("", "world"), "world");
        assert_eq!(join("trans-", "late"), "translate");
        // 大写开头不是断词，连字符留着
        assert_eq!(join("well-", "Known"), "well- Known");
        assert_eq!(join("你好", "世界"), "你好世界");
        assert_eq!(join("Hello", ", world"), "Hello, world");
        assert_eq!(join("(", "note)"), "(note)");
    }

    #[test]
    fn sentence_end_cases() {
        assert!(ends_sentence("Hello."));
        assert!(ends_sentence("Hello.\""));
        assert!(ends_sentence("你好。"));
        assert!(ends_sentence("Note:"));
        assert!(!ends_sentence("Hello,"));
        assert!(!ends_sentence("Hello"));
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
