//! 后台识别和翻译。主线程只发命令、取结果，不等模型跑完。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::app::WM_APP_RESULT;
use crate::capture::Image;
use crate::gfx::Gfx;
use crate::layout::{self, Block, Part};
use crate::{paint, para};

/// 距离最后一次 prepare 或 process 这么久，就释放两个引擎。
const IDLE: Duration = Duration::from_secs(5 * 60);

pub struct Job {
    pub id: u64,
    pub image: Image,
    pub dpi: u32,
}

pub struct Paragraph {
    pub source: String,
    /// None：没翻译（以中日韩文字为主，或者翻译引擎不可用）
    pub target: Option<String>,
}

pub struct Outcome {
    pub id: u64,
    pub paragraphs: Vec<Paragraph>,
    /// 译文排回原位置的图，和提交的图一样大。没有可翻译的段落或排版失败时为 None
    pub image: Option<Image>,
    /// 给用户看的问题说明，例如"本地翻译不可用：……"，没有问题时为 None
    pub notice: Option<String>,
}

enum Cmd {
    Prepare,
    Submit(Job),
    Quit,
}

pub struct Worker {
    tx: Sender<Cmd>,
    results: Receiver<Outcome>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// 启动线程。结果放进内部的 channel 后，给 notify 窗口 PostMessage(WM_APP_RESULT)，
    /// 只是"有结果了"的通知，不带数据（不要用 lParam 传指针）。
    pub fn start(notify: HWND) -> Worker {
        let (tx, rx) = mpsc::channel();
        let (result_tx, results) = mpsc::channel();
        // HWND 不是 Send，传进线程时转成 isize
        let notify = notify.0 as isize;
        let thread = std::thread::Builder::new()
            .name("translay-worker".into())
            .spawn(move || run(rx, result_tx, notify))
            .expect("spawn worker");
        Worker {
            tx,
            results,
            thread: Some(thread),
        }
    }

    /// 按热键时调用：引擎没加载就加载，加载过了只刷新"最后使用时间"。不阻塞。
    pub fn prepare(&self) {
        let _ = self.tx.send(Cmd::Prepare);
    }

    /// 提交一张图。按提交顺序依次处理。不阻塞。
    pub fn submit(&self, job: Job) {
        let _ = self.tx.send(Cmd::Submit(job));
    }

    /// 取出所有已完成的结果，不阻塞。
    pub fn take_results(&self) -> Vec<Outcome> {
        let mut out = Vec::new();
        while let Ok(item) = self.results.try_recv() {
            out.push(item);
        }
        out
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(rx: Receiver<Cmd>, tx: Sender<Outcome>, notify: isize) {
    let mut engines = Engines::new();
    loop {
        let cmd = match engines.idle_timeout() {
            Some(wait) => match rx.recv_timeout(wait) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => {
                    engines.release_idle();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            },
        };
        match cmd {
            Cmd::Quit => break,
            Cmd::Prepare => engines.ensure(),
            Cmd::Submit(job) => {
                let mut outcome = engines.process(&job.image, job.dpi);
                outcome.id = job.id;
                if tx.send(outcome).is_err() {
                    break;
                }
                let hwnd = HWND(notify as *mut core::ffi::c_void);
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_RESULT, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

/// 识别和翻译引擎，以及最后使用时间。测试直接调用 `process`，不经过线程。
struct Engines {
    ocr: Option<ocr::Engine>,
    mt: Option<(Arc<mt::Library>, mt::Translator)>,
    ocr_error: Option<String>,
    mt_error: Option<String>,
    /// 排译文图用。第一次用时建，不随空闲释放（很小）。
    gfx: Option<Gfx>,
    /// 有引擎占用着内存时才计时；到点释放。
    last_used: Option<Instant>,
}

impl Engines {
    fn new() -> Self {
        Self {
            ocr: None,
            mt: None,
            ocr_error: None,
            mt_error: None,
            gfx: None,
            last_used: None,
        }
    }

    fn ensure(&mut self) {
        if self.ocr.is_none() {
            let dir = models_dir().join("ppocrv5");
            let t = Instant::now();
            match ocr::Engine::new(&dir, &ocr::Options::default()) {
                Ok(engine) => {
                    eprintln!("[worker] ocr loaded in {:.0}ms", elapsed_ms(t));
                    self.ocr = Some(engine);
                    self.ocr_error = None;
                }
                Err(e) => {
                    eprintln!("[worker] ocr load failed: {e}");
                    self.ocr_error = Some(e.to_string());
                }
            }
        }
        if self.mt.is_none() {
            let t = Instant::now();
            match load_mt() {
                Ok(pair) => {
                    eprintln!("[worker] mt loaded in {:.0}ms", elapsed_ms(t));
                    self.mt = Some(pair);
                    self.mt_error = None;
                }
                Err(e) => {
                    eprintln!("[worker] mt load failed: {e}");
                    self.mt_error = Some(e);
                }
            }
        }
        // 加载失败时两个都是 None，没有东西要释放，也不开始计时
        self.touch();
    }

    fn process(&mut self, image: &Image, dpi: u32) -> Outcome {
        self.ensure();
        let outcome = self.recognize(image, dpi);
        self.touch();
        outcome
    }

    fn recognize(&mut self, image: &Image, dpi: u32) -> Outcome {
        let (w, h) = (image.width, image.height);
        let side = det_max_side(w, h, dpi);
        let Some(engine) = self.ocr.as_mut() else {
            let err = self
                .ocr_error
                .clone()
                .unwrap_or_else(|| "未知错误".to_string());
            eprintln!("[worker] {w}x{h} dpi {dpi} det_max_side {side} ocr unavailable: {err}");
            return Outcome {
                id: 0,
                paragraphs: Vec::new(),
                image: None,
                notice: Some(format!("文字识别不可用：{err}")),
            };
        };

        let opts = ocr::Options {
            det_max_side: side,
            ..ocr::Options::default()
        };
        let view = ocr::Image {
            width: w,
            height: h,
            stride: w as usize * 4,
            bgra: &image.data,
        };
        let t = Instant::now();
        let recognized = engine.recognize(&view, &opts);
        let ocr_ms = elapsed_ms(t);
        let (lines, _) = match recognized {
            Ok(v) => v,
            Err(e) => {
                eprintln!(
                    "[worker] {w}x{h} dpi {dpi} det_max_side {side} ocr failed in {ocr_ms:.0}ms: {e}"
                );
                return Outcome {
                    id: 0,
                    paragraphs: Vec::new(),
                    image: None,
                    notice: Some(format!("文字识别不可用：{e}")),
                };
            }
        };

        let parts: Vec<Part<'_>> = lines
            .iter()
            .map(|line| Part {
                text: &line.text,
                rect: line.rect,
            })
            .collect();
        let t = Instant::now();
        let blocks = layout::analyze(image, &parts);
        let layout_ms = elapsed_ms(t);
        let nlines = lines.len();
        if blocks.is_empty() {
            eprintln!(
                "[worker] {w}x{h} dpi {dpi} det_max_side {side} ocr {ocr_ms:.0}ms {nlines} lines, 0 paras, mt -"
            );
            return Outcome {
                id: 0,
                paragraphs: Vec::new(),
                image: None,
                notice: Some("没有识别到文字".into()),
            };
        }

        let mut paragraphs: Vec<Paragraph> = blocks
            .iter()
            .map(|b| Paragraph {
                source: b.source.clone(),
                target: None,
            })
            .collect();
        let todo: Vec<usize> = paragraphs
            .iter()
            .enumerate()
            .filter(|(_, p)| !para::skip_translation(&p.source))
            .map(|(i, _)| i)
            .collect();

        let (mt_note, mut notice) = self.translate_into(&mut paragraphs, &todo);
        let t = Instant::now();
        let image = self.paint(image, &blocks, &paragraphs);
        let paint_ms = elapsed_ms(t);
        if notice.is_none() && image.is_none() {
            notice = Some(if paragraphs.iter().any(|p| p.target.is_some()) {
                "译文排版失败".into()
            } else {
                "没有需要翻译的英文".into()
            });
        }
        eprintln!(
            "[worker] {w}x{h} dpi {dpi} det_max_side {side} ocr {ocr_ms:.0}ms {nlines} lines, {} paras (layout {layout_ms:.1}ms), mt {mt_note}, paint {paint_ms:.1}ms",
            paragraphs.len()
        );
        Outcome {
            id: 0,
            paragraphs,
            image,
            notice,
        }
    }

    /// 把译文画回原图。没有译文时不画。
    fn paint(
        &mut self,
        image: &Image,
        blocks: &[Block],
        paragraphs: &[Paragraph],
    ) -> Option<Image> {
        if paragraphs.iter().all(|p| p.target.is_none()) {
            return None;
        }
        if self.gfx.is_none() {
            match Gfx::new() {
                Ok(g) => self.gfx = Some(g),
                Err(e) => {
                    eprintln!("[worker] gfx init failed: {e}");
                    return None;
                }
            }
        }
        let gfx = self.gfx.as_ref()?;
        let targets: Vec<Option<String>> = paragraphs.iter().map(|p| p.target.clone()).collect();
        match paint::compose(gfx, image, blocks, &targets) {
            Ok(img) => Some(img),
            Err(e) => {
                eprintln!("[worker] paint failed: {e}");
                None
            }
        }
    }

    /// 需要翻译的段落一次送进去。引擎不可用或出错时，所有 target 保持 None。
    fn translate_into(
        &self,
        paragraphs: &mut [Paragraph],
        todo: &[usize],
    ) -> (String, Option<String>) {
        if todo.is_empty() {
            return ("-".into(), None);
        }
        let Some((_, translator)) = &self.mt else {
            let err = self
                .mt_error
                .clone()
                .unwrap_or_else(|| "未知错误".to_string());
            return ("-".into(), Some(format!("本地翻译不可用：{err}")));
        };
        let texts: Vec<&str> = todo
            .iter()
            .map(|&i| paragraphs[i].source.as_str())
            .collect();
        let t = Instant::now();
        let translated = translator.translate(&texts, false);
        let note = format!("{:.0}ms", elapsed_ms(t));
        match translated {
            Ok(outs) => {
                for (i, text) in todo.iter().copied().zip(outs) {
                    let text = mt::fix_zh_punct(&text);
                    // 译出来和原文一样（UTF-8、产品名）：当没翻译，原图不动
                    if text.trim() != paragraphs[i].source.trim() {
                        paragraphs[i].target = Some(text);
                    }
                }
                (note, None)
            }
            Err(e) => (note, Some(format!("本地翻译不可用：{e}"))),
        }
    }

    fn touch(&mut self) {
        if self.ocr.is_some() || self.mt.is_some() {
            self.last_used = Some(Instant::now());
        }
    }

    fn idle_timeout(&self) -> Option<Duration> {
        let started = self.last_used?;
        if self.ocr.is_none() && self.mt.is_none() {
            return None;
        }
        Some(IDLE.saturating_sub(started.elapsed()))
    }

    fn release_idle(&mut self) {
        if self.ocr.is_none() && self.mt.is_none() {
            return;
        }
        self.ocr = None;
        self.mt = None;
        self.last_used = None;
        eprintln!("[worker] idle release");
    }
}

/// 先找 exe 旁边的 models，没有再用仓库里的。
fn models_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let models = dir.join("models");
        if models.is_dir() {
            return models;
        }
    }
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../models"))
}

fn load_mt() -> Result<(Arc<mt::Library>, mt::Translator), String> {
    let lib = mt::Library::load(None).map_err(|e| e.to_string())?;
    let config = models_dir()
        .join("bergamot")
        .join("enzh")
        .join("config.yml");
    let translator = mt::Translator::new(&lib, &config, None, 1).map_err(|e| e.to_string())?;
    Ok((lib, translator))
}

fn elapsed_ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// 检测最长边：先按 DPI 缩到相当于 100% 的大小，再限制在 32..=1920。dpi 为 0 时当 96。
fn det_max_side(w: u32, h: u32, dpi: u32) -> u32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    let long = u64::from(w.max(h));
    let scaled = (long * 96).div_ceil(u64::from(dpi));
    scaled.clamp(32, 1920) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn det_max_side_follows_dpi() {
        assert_eq!(det_max_side(1920, 1080, 96), 1920);
        assert_eq!(det_max_side(1600, 620, 192), 800);
        assert_eq!(det_max_side(3200, 2000, 192), 1600);
        assert_eq!(det_max_side(1920, 1080, 0), 1920);
        assert_eq!(det_max_side(10, 8, 96), 32);
    }

    #[test]
    fn sample_images() {
        if !assets_ready() {
            eprintln!("跳过");
            return;
        }
        let mut engines = Engines::new();
        let en = run_case(&mut engines, "en-article");
        let zh = run_case(&mut engines, "zh-article");
        let ui = run_case(&mut engines, "ui-small");

        let en_src: Vec<&str> = en.paragraphs.iter().map(|p| p.source.as_str()).collect();
        assert_eq!(en.paragraphs.len(), 8, "{en_src:?}");
        for (i, p) in en.paragraphs.iter().enumerate() {
            let target = p.target.as_deref().unwrap_or("");
            assert!(
                has_han(target),
                "para {i} target {target:?} source {}",
                p.source
            );
        }
        let second = &en.paragraphs[1];
        assert!(
            second.source.starts_with("The overlay window"),
            "{}",
            second.source
        );
        assert!(second.source.ends_with("intervals."), "{}", second.source);

        assert!(
            ui.paragraphs.iter().any(|p| p.target.is_some()),
            "{:?}",
            ui.paragraphs.iter().map(|p| &p.source).collect::<Vec<_>>()
        );

        let zh_src: Vec<&str> = zh.paragraphs.iter().map(|p| p.source.as_str()).collect();
        assert_eq!(zh.paragraphs.len(), 6, "{zh_src:?}");
        for (i, p) in zh.paragraphs.iter().enumerate() {
            assert!(
                p.target.is_none(),
                "para {i} source {:?} target {:?}",
                p.source,
                p.target
            );
        }
    }

    /// 译文图效果预览，写到 .delegate/tmp/preview-*.png：
    /// cargo test --release render_preview -- --ignored --nocapture
    /// 另外的图用环境变量 TRANSLAY_PREVIEW 给，分号分隔，按 96 DPI 处理。
    #[test]
    #[ignore]
    fn render_preview() {
        if !assets_ready() {
            eprintln!("跳过");
            return;
        }
        let mut engines = Engines::new();
        engines.ensure();
        let mut cases: Vec<(String, Image, u32)> = Vec::new();
        for name in ["en-article", "ui-small", "zh-article"] {
            let path = std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../ocr/testdata/images"
            ))
            .join(format!("{name}.png"));
            let (width, height, data) = load_png(&path).unwrap();
            cases.push((
                name.into(),
                Image {
                    width,
                    height,
                    data,
                },
                case_dpi(name),
            ));
        }
        if let Ok(list) = std::env::var("TRANSLAY_PREVIEW") {
            for p in list.split(';').filter(|p| !p.is_empty()) {
                let path = std::path::PathBuf::from(p);
                let (width, height, data) = load_png(&path).unwrap();
                let name = path.file_stem().unwrap().to_string_lossy().to_string();
                cases.push((
                    name,
                    Image {
                        width,
                        height,
                        data,
                    },
                    96,
                ));
            }
        }
        for (name, image, dpi) in cases {
            if let Some(ocr) = engines.ocr.as_mut() {
                let view = ocr::Image {
                    width: image.width,
                    height: image.height,
                    stride: image.width as usize * 4,
                    bgra: &image.data,
                };
                let opts = ocr::Options {
                    det_max_side: det_max_side(image.width, image.height, dpi),
                    ..ocr::Options::default()
                };
                for l in ocr.recognize(&view, &opts).unwrap().0 {
                    eprintln!(
                        "    box {:?} h {} {:?}",
                        l.rect,
                        l.rect[3] - l.rect[1],
                        l.text
                    );
                }
            }
            let out = engines.process(&image, dpi);
            for p in &out.paragraphs {
                eprintln!("  {:?} -> {:?}", p.source, p.target);
            }
            if let Some(img) = &out.image {
                crate::gfx::tests::save_png(
                    &crate::gfx::tests::tmp_dir().join(format!("preview-{name}.png")),
                    img.width,
                    img.height,
                    &img.data,
                );
            }
        }
    }

    fn run_case(engines: &mut Engines, name: &str) -> Outcome {
        let path = std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../ocr/testdata/images"
        ))
        .join(format!("{name}.png"));
        let (width, height, data) = load_png(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let image = Image {
            width,
            height,
            data,
        };
        engines.process(&image, case_dpi(name))
    }

    fn case_dpi(name: &str) -> u32 {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../ocr/testdata/cases.json"
        ))
        .unwrap();
        let marker = format!("\"name\": \"{name}\"");
        let at = text
            .find(&marker)
            .unwrap_or_else(|| panic!("missing case {name}"));
        let rest = &text[at..];
        let key = "\"scale\": ";
        let scale_at = rest
            .find(key)
            .unwrap_or_else(|| panic!("missing scale for {name}"));
        let digits: String = rest[scale_at + key.len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        96 * digits.parse::<u32>().unwrap()
    }

    fn assets_ready() -> bool {
        let root = models_dir();
        let ocr_dir = root.join("ppocrv5");
        ocr_dir.join("det.onnx").is_file()
            && ocr_dir.join("rec.onnx").is_file()
            && ocr_dir.join("dict.txt").is_file()
            && root
                .join("bergamot")
                .join("enzh")
                .join("config.yml")
                .is_file()
            && dll_present()
    }

    fn dll_present() -> bool {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
            && dir.join("translay_bergamot.dll").is_file()
        {
            return true;
        }
        std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../deps/bin/translay_bergamot.dll"
        ))
        .is_file()
    }

    fn has_han(text: &str) -> bool {
        text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    }

    fn load_png(path: &std::path::Path) -> Result<(u32, u32, Vec<u8>), String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let decoder = png::Decoder::new(std::io::BufReader::new(file));
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let size = reader
            .output_buffer_size()
            .ok_or("PNG 解码缓冲区尺寸无效")?;
        let mut buf = vec![0u8; size];
        let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let data = &buf[..info.buffer_size()];
        if info.bit_depth != png::BitDepth::Eight {
            return Err(format!("只支持 8 位 PNG，实际 {:?}", info.bit_depth));
        }
        let w = info.width;
        let h = info.height;
        let bgra = match info.color_type {
            png::ColorType::Rgb => {
                let mut out = Vec::with_capacity(w as usize * h as usize * 4);
                for px in data.as_chunks::<3>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
                out
            }
            png::ColorType::Rgba => {
                let mut out = Vec::with_capacity(data.len());
                for px in data.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
                out
            }
            png::ColorType::Grayscale => {
                let mut out = Vec::with_capacity(w as usize * h as usize * 4);
                for &g in data {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
            png::ColorType::GrayscaleAlpha => {
                let mut out = Vec::with_capacity(data.len() * 2);
                for px in data.as_chunks::<2>().0 {
                    out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
                out
            }
            other => return Err(format!("不支持的 PNG 颜色 {:?}", other)),
        };
        Ok((w, h, bgra))
    }
}
