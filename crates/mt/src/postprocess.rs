//! 英译中之后的半角标点整理。模型输出半角标点，这里按上下文换成中文标点。

/// 半角标点换成中文标点，并去掉全角标点与后面汉字之间的空格。
pub fn fix_zh_punct(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let convert = paren_convert(&chars);
    let mut drop_space = vec![false; chars.len()];
    for (i, &c) in chars.iter().enumerate() {
        if c == '(' && convert[i] {
            let mut j = i;
            while j > 0 && chars[j - 1] == ' ' {
                j -= 1;
                drop_space[j] = true;
            }
        }
    }

    let mut mapped = Vec::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        if drop_space[i] {
            continue;
        }
        mapped.push(match c {
            ',' | ';' | ':' | '?' | '!' if prev_non_space_is_cjk(&chars, i) => full_punct(c),
            '.' if period_to_full(&chars, i) => '。',
            '(' if convert[i] => '（',
            ')' if convert[i] => '）',
            _ => c,
        });
    }
    squeeze_spaces(&mapped)
}

fn paren_convert(chars: &[char]) -> Vec<bool> {
    let mut mask = vec![false; chars.len()];
    let mut stack = Vec::new();
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '(' => {
                let convert =
                    prev_non_space_is_cjk(chars, i) || chars.get(i + 1).is_some_and(|n| is_cjk(*n));
                mask[i] = convert;
                stack.push(convert);
            }
            ')' => {
                if let Some(convert) = stack.pop() {
                    mask[i] = convert;
                }
            }
            _ => {}
        }
    }
    mask
}

fn prev_non_space_is_cjk(chars: &[char], i: usize) -> bool {
    let mut j = i;
    while j > 0 {
        j -= 1;
        if chars[j] != ' ' {
            return is_cjk(chars[j]);
        }
    }
    false
}

fn period_to_full(chars: &[char], i: usize) -> bool {
    if i == 0 || !is_cjk_letter(chars[i - 1]) {
        return false;
    }
    match chars.get(i + 1) {
        None => true,
        Some(c) if c.is_whitespace() || is_cjk(*c) => true,
        Some(_) => false,
    }
}

fn full_punct(c: char) -> char {
    match c {
        ',' => '，',
        ';' => '；',
        ':' => '：',
        '?' => '？',
        '!' => '！',
        _ => c,
    }
}

/// 全角标点紧挨着后面的 CJK 时，去掉中间连续的半角空格。汉字之间的空格保留。
fn squeeze_spaces(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == ' ' {
            let start = i;
            while i < chars.len() && chars[i] == ' ' {
                i += 1;
            }
            let drop =
                start > 0 && is_fw_punct(chars[start - 1]) && i < chars.len() && is_cjk(chars[i]);
            if !drop {
                out.extend(std::iter::repeat_n(' ', i - start));
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn is_cjk(c: char) -> bool {
    is_cjk_letter(c) || is_fw_punct(c)
}

fn is_cjk_letter(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F | 0x3040..=0x30FF
    )
}

fn is_fw_punct(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x303F | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF65
    ) || matches!(c, '“' | '”' | '‘' | '’' | '—' | '…')
}

#[cfg(test)]
mod tests {
    use super::fix_zh_punct;

    #[test]
    fn required_cases() {
        let cases = [
            (
                "文本检测采用可区分的二进制网络(DBNet)。 每条检测到的线被裁剪,调整至48像素的高度",
                "文本检测采用可区分的二进制网络（DBNet）。每条检测到的线被裁剪，调整至48像素的高度",
            ),
            ("问题? 发送邮件", "问题？发送邮件"),
            (
                "版本 0.1.0(构建 2026-12-16)——保留所有权利。",
                "版本 0.1.0（构建 2026-12-16）——保留所有权利。",
            ),
            (
                "使用 Ryzen 7 6800H 测量:3200 x 2000 时",
                "使用 Ryzen 7 6800H 测量：3200 x 2000 时",
            ),
            ("参见第4.2节", "参见第4.2节"),
            ("现在是下午3点半,不是吗?", "现在是下午3点半，不是吗？"),
            ("保存 不要保存 取消", "保存 不要保存 取消"),
            (
                "Hello, world! See example.com at 3:30.",
                "Hello, world! See example.com at 3:30.",
            ),
            ("", ""),
        ];
        for (input, expect) in cases {
            assert_eq!(fix_zh_punct(input), expect, "输入: {input}");
        }
    }

    #[test]
    fn keeps_numbers_and_latin() {
        assert_eq!(fix_zh_punct("4.2"), "4.2");
        assert_eq!(fix_zh_punct("0.1.0"), "0.1.0");
        assert_eq!(fix_zh_punct("example.com"), "example.com");
        assert_eq!(fix_zh_punct("3:30"), "3:30");
        assert_eq!(fix_zh_punct("a, b"), "a, b");
        assert_eq!(fix_zh_punct("hello (world)"), "hello (world)");
    }

    #[test]
    fn parens_and_repeated_spaces() {
        assert_eq!(fix_zh_punct("网络 (DBNet)"), "网络（DBNet）");
        assert_eq!(fix_zh_punct("你好(a(中))"), "你好（a（中））");
        assert_eq!(fix_zh_punct("问题?  发送邮件"), "问题？发送邮件");
        assert_eq!(fix_zh_punct("好."), "好。");
        assert_eq!(fix_zh_punct("好.a"), "好.a");
    }
}
