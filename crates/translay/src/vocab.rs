//! 翻译模型源语言词表里的完整英文词，用来判断单独一个词是不是名字。
//!
//! 整段只有一个首字母大写的词时，看不出是 "Settings" 这样的普通词还是 "Translay" 这样的名字。
//! 翻译模型的 SentencePiece 词表里有约 2.4 万个完整的英文词（带词首标记 `▁` 的片段）：
//! 词表里没有、去掉常见词尾也拼不出来的词，模型只能拆成几个片段去翻，单独出现时译出来的多是乱的
//! （"Translay" → "Trans" + "lay" → 传输），不如保留原文。
//! 词表里有的名字（WeChat、Huawei）模型认识，照常翻（微信、华为）。
//!
//! 这个词表是给模型切子词用的，当词典不全（Shuffle、Fork、Eject 都不在里面），
//! 所以词表里没有的再问 Windows 自带的英文拼写检查：拼写正确的照常翻，拼错的才当名字。
//! 系统没有英文拼写检查时只看词表。

use std::path::Path;

/// 词表里没有、但界面上常见的词（多是复合词和缩写），照常翻。
const UI_WORDS: &[&str] = &[
    "addon",
    "addons",
    "annotate",
    "bibliography",
    "changelog",
    "checkbox",
    "clipboard",
    "dropdown",
    "fullscreen",
    "glossary",
    "hibernate",
    "hotkey",
    "hotkeys",
    "inbox",
    "indent",
    "italic",
    "lockscreen",
    "login",
    "logout",
    "mute",
    "navbar",
    "outbox",
    "readme",
    "redo",
    "retry",
    "screensaver",
    "sidebar",
    "signin",
    "signout",
    "signup",
    "sitemap",
    "statusbar",
    "toolbar",
    "undo",
    "unmute",
    "unpin",
    "unsubscribe",
    "username",
    "webhook",
    "webhooks",
];

const SUFFIXES: &[&str] = &[
    "ations", "ation", "ments", "ment", "ness", "able", "ings", "ing", "ers", "ies", "ity", "ive",
    "ize", "ise", "ed", "er", "es", "ly", "al", "or", "s",
];
const PREFIXES: &[&str] = &["un", "re", "pre", "dis", "sub", "non", "auto", "multi"];

pub struct Vocab {
    /// 小写、排好序的词，用 '\n' 连在一起；offsets[i] 是第 i 个词的开头
    text: Box<str>,
    offsets: Box<[u32]>,
    speller: std::cell::OnceCell<Option<Speller>>,
}

impl Vocab {
    /// 读 SentencePiece 模型文件（protobuf：ModelProto.pieces = 1，SentencePiece.piece = 1）。
    pub fn load(path: &Path) -> Result<Vocab, String> {
        let data = std::fs::read(path).map_err(|e| format!("读 {}：{e}", path.display()))?;
        let mut words: Vec<String> = Vec::new();
        let mut it = Proto::new(&data);
        while let Some((field, value)) = it.next_field()? {
            let (1, Value::Bytes(piece_msg)) = (field, value) else {
                continue;
            };
            let mut inner = Proto::new(piece_msg);
            while let Some((field, value)) = inner.next_field()? {
                if let (1, Value::Bytes(piece)) = (field, value) {
                    // 词首标记 ▁ 是 E2 96 81
                    if let Some(word) = piece.strip_prefix("\u{2581}".as_bytes())
                        && word.len() >= 2
                        && word.iter().all(u8::is_ascii_alphabetic)
                    {
                        words.push(String::from_utf8_lossy(word).to_ascii_lowercase());
                    }
                }
            }
        }
        if words.is_empty() {
            return Err(format!("{} 里没有英文词", path.display()));
        }
        Ok(Vocab::from_words(words))
    }

    fn from_words(mut words: Vec<String>) -> Vocab {
        words.extend(UI_WORDS.iter().map(|w| w.to_string()));
        words.sort_unstable();
        words.dedup();
        let mut text = String::with_capacity(words.iter().map(|w| w.len() + 1).sum());
        let mut offsets = Vec::with_capacity(words.len());
        for w in &words {
            offsets.push(text.len() as u32);
            text.push_str(w);
            text.push('\n');
        }
        Vocab {
            text: text.into_boxed_str(),
            offsets: offsets.into_boxed_slice(),
            speller: std::cell::OnceCell::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.offsets.len()
    }

    fn word(&self, i: usize) -> &str {
        let start = self.offsets[i] as usize;
        let end = self.text[start..]
            .find('\n')
            .map_or(self.text.len(), |n| start + n);
        &self.text[start..end]
    }

    fn contains(&self, w: &str) -> bool {
        let mut lo = 0;
        let mut hi = self.offsets.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            match self.word(mid).cmp(w) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return true,
            }
        }
        false
    }

    /// 是不是认识的英文词（小写）：在词表里，或者去掉常见词尾（bookmarks → bookmark、
    /// notifications → notify）、词头（unsubscribe → subscribe）后在，或者由两个 4 个字母以上的词拼成
    /// （clipboard、fullscreen）。"translay" 拆成 trans + lay，lay 不够 4 个字母，不算。
    fn knows(&self, w: &str) -> bool {
        if self.contains(w) {
            return true;
        }
        for suf in SUFFIXES {
            let Some(stem) = w.strip_suffix(suf) else {
                continue;
            };
            if stem.len() < 3 {
                continue;
            }
            // 去掉词尾后可能少了 e / y，或者多了一个重复的辅音（stopped → stop）
            let doubled = stem.len() > 3
                && stem.as_bytes()[stem.len() - 1] == stem.as_bytes()[stem.len() - 2];
            if self.contains(stem)
                || self.contains(&format!("{stem}e"))
                || self.contains(&format!("{stem}y"))
                || (doubled && self.contains(&stem[..stem.len() - 1]))
            {
                return true;
            }
        }
        for pre in PREFIXES {
            if let Some(rest) = w.strip_prefix(pre)
                && rest.len() >= 4
                && self.knows(rest)
            {
                return true;
            }
        }
        (4..=w.len().saturating_sub(4)).any(|k| self.contains(&w[..k]) && self.contains(&w[k..]))
    }

    /// 整段只有一个首字母大写（或全大写）的英文词，翻译模型不认识，拼写检查也说拼错了：当名字，不翻。
    pub fn unknown_name(&self, text: &str) -> bool {
        self.unknown_name_with(text, |w| {
            self.speller
                .get_or_init(Speller::new)
                .as_ref()
                .and_then(|s| s.check(w))
        })
    }

    /// `spell`：拼写正确时 Some(true)，拼错 Some(false)，没法检查 None。
    fn unknown_name_with(&self, text: &str, spell: impl Fn(&str) -> Option<bool>) -> bool {
        let word = text
            .trim()
            .trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '!' | '?' | '.' | '"' | '\''));
        if word.len() < 3
            || !word.bytes().all(|b| b.is_ascii_alphabetic())
            || !word.as_bytes()[0].is_ascii_uppercase()
        {
            return false;
        }
        !self.knows(&word.to_ascii_lowercase()) && spell(word) != Some(true)
    }
}

/// Windows 自带的英文拼写检查（Windows 8 起有）。建一个要 200 多毫秒，所以第一次用到时才建，
/// 之后复用，跟词表一起释放。只有单独一个、词表里又没有的词才会问到。
struct Speller(windows::Win32::Globalization::ISpellChecker);

impl Speller {
    /// 系统没有英文拼写检查或者出错时为 None。
    fn new() -> Option<Speller> {
        use windows::Win32::Globalization::{ISpellCheckerFactory, SpellCheckerFactory};
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        };
        use windows::core::HSTRING;
        unsafe {
            // 不配对 CoUninitialize：拼写检查器要在这个线程上一直能用。
            // 线程已经按别的方式初始化过 COM 时返回错误，照样能用。
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let factory: ISpellCheckerFactory =
                CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let tag = HSTRING::from("en-US");
            if !factory.IsSupported(&tag).ok()?.as_bool() {
                return None;
            }
            factory.CreateSpellChecker(&tag).ok().map(Speller)
        }
    }

    /// Some(true) 拼写正确，Some(false) 拼错，None 出错。
    fn check(&self, word: &str) -> Option<bool> {
        use windows::Win32::Foundation::S_OK;
        use windows::core::HSTRING;
        unsafe {
            let errors = self.0.Check(&HSTRING::from(word)).ok()?;
            let mut first = None;
            let hr = errors.Next(&mut first);
            Some(!(hr == S_OK && first.is_some()))
        }
    }
}

enum Value<'a> {
    Bytes(&'a [u8]),
    Other,
}

/// 只够读 SentencePiece 词表的最小 protobuf 读取器。
struct Proto<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Proto<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = *self.data.get(self.pos).ok_or("词表文件不完整")?;
            self.pos += 1;
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Ok(v);
            }
        }
        Err("词表文件格式不对".into())
    }

    fn next_field(&mut self) -> Result<Option<(u64, Value<'a>)>, String> {
        if self.pos >= self.data.len() {
            return Ok(None);
        }
        let key = self.varint()?;
        let value = match key & 7 {
            0 => {
                self.varint()?;
                Value::Other
            }
            1 => {
                self.pos += 8;
                Value::Other
            }
            2 => {
                let len = self.varint()? as usize;
                let end = self.pos.checked_add(len).filter(|&e| e <= self.data.len());
                let end = end.ok_or("词表文件不完整")?;
                let bytes = &self.data[self.pos..end];
                self.pos = end;
                Value::Bytes(bytes)
            }
            5 => {
                self.pos += 4;
                Value::Other
            }
            _ => return Err("词表文件格式不对".into()),
        };
        if self.pos > self.data.len() {
            return Err("词表文件不完整".into());
        }
        Ok(Some((key >> 3, value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab(words: &[&str]) -> Vocab {
        Vocab::from_words(words.iter().map(|w| w.to_string()).collect())
    }

    #[test]
    fn known_words_and_derived_forms() {
        let v = vocab(&[
            "settings",
            "local",
            "bookmark",
            "notification",
            "subscribe",
            "stop",
            "trans",
            "lay",
            "full",
            "screen",
        ]);
        let no_spell = |_: &str| None;
        let unknown = |w: &str| v.unknown_name_with(w, no_spell);
        for w in [
            "Settings",
            "Local",
            "Bookmarks",
            "Notifications",
            "Resubscribe",
            "Stopped",
            "Fullscreen",
            "Undo",
            "Inbox",
            "OK",
            "Hi",
            "Local:",
        ] {
            assert!(!unknown(w), "{w}");
        }
        for w in ["Translay", "Figma", "Vercel", "NVIDIA"] {
            assert!(unknown(w), "{w}");
        }
        // 不是单个首字母大写的词：不归这里管
        for w in ["translay", "Translay Local", "v1.2"] {
            assert!(!unknown(w), "{w}");
        }
        // 词表里没有，但拼写检查说拼写正确：照常翻
        assert!(!v.unknown_name_with("Shuffle", |_| Some(true)));
        assert!(v.unknown_name_with("Translay", |_| Some(false)));
    }

    #[test]
    fn parses_sentencepiece_model() {
        // ModelProto { pieces: [{piece: "▁Local"}, {piece: "ing"}, {piece: "▁x"}] }
        fn piece(s: &str) -> Vec<u8> {
            let mut inner = vec![0x0a, s.len() as u8];
            inner.extend_from_slice(s.as_bytes());
            inner.extend_from_slice(&[0x15, 0, 0, 0, 0]); // score: float
            let mut out = vec![0x0a, inner.len() as u8];
            out.extend(inner);
            out
        }
        let mut data = Vec::new();
        for s in ["\u{2581}Local", "ing", "\u{2581}x"] {
            data.extend(piece(s));
        }
        data.extend_from_slice(&[0x12, 0x02, 0x08, 0x01]); // trainer_spec，跳过
        let path = std::env::temp_dir().join(format!("translay-vocab-{}.spm", std::process::id()));
        std::fs::write(&path, &data).unwrap();
        let v = Vocab::load(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(v.contains("local"));
        assert!(!v.contains("ing"));
        assert!(!v.contains("x"));
    }

    /// 真的词表加系统拼写检查：常见界面词都照常翻，"Translay" 当名字。
    #[test]
    fn real_vocab() {
        let path = std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../models/bergamot/enzh/srcvocab.enzh.spm"
        ));
        if !path.is_file() {
            eprintln!("没有词表，跳过");
            return;
        }
        let v = Vocab::load(&path).unwrap();
        assert!(v.len() > 15_000, "{}", v.len());
        for w in [
            "Settings",
            "Local",
            "Preferences",
            "Bookmarks",
            "Notifications",
            "Extensions",
            "Repository",
            "Shuffle",
            "Fork",
            "Eject",
            "Snooze",
            "Taskbar",
            "Keypad",
            "Squash",
            "Stash",
            "Sidebar",
            "Clipboard",
            "Undo",
            "Inbox",
            "Download",
            "Desktop",
            "WeChat",
        ] {
            assert!(!v.unknown_name(w), "{w}");
        }
        for w in ["Translay", "Vercel"] {
            assert!(v.unknown_name(w), "{w}");
        }
    }
}
