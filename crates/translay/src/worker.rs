//! 后台识别和翻译。主线程只发命令、取结果，不等模型跑完。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::app::{WM_APP_MODELS_RELEASED, WM_APP_RESULT};
use crate::capture::Image;
use crate::gfx::Gfx;
use crate::layout::{self, Block, Part};
use crate::vocab::Vocab;
use crate::{paint, para};

/// 一个引擎这么久没用就释放（OCR 和翻译各自计时）。OCR 约 135MB、翻译约 150MB 物理内存；
/// OCR 每次弹出遮罩都会先加载，在用户拖选区的时候就做完了，所以可以放得勤一些。
/// 测试时用环境变量 TRANSLAY_IDLE_MS 改短。
const IDLE: Duration = Duration::from_secs(2 * 60);

/// 这么久之内翻译过，弹出遮罩时就把翻译模型也提前加载上；否则等真要翻译时再加载（约 0.2 秒）。
/// 只截图不翻译时就不会加载翻译模型，省下它常驻的约 160MB 和加载时约 140MB 的瞬时峰值。
const MT_WARM: Duration = Duration::from_secs(10 * 60);

/// 有没有模型（OCR 或翻译）加载着。主线程据此判断进程是不是彻底闲下来了。
static MODELS_LOADED: AtomicBool = AtomicBool::new(false);

pub fn models_loaded() -> bool {
    MODELS_LOADED.load(Ordering::Relaxed)
}

pub struct Job {
    pub id: u64,
    pub rect: RECT,
    pub image: Image,
    pub dpi: u32,
    pub online_mt: bool,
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
    /// true 表示这是异步 Google 在线翻译升级结果，用来静默替换本地译文。
    pub is_upgrade: bool,
}

enum Cmd {
    Prepare,
    PrecomputeStart {
        session: u64,
        screen_rect: RECT,
        dpi: u32,
        image: Image,
    },
    PrecomputeHint {
        session: u64,
        rect: RECT,
    },
    CancelPrecompute,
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

    /// 遮罩弹出后异步送来当前屏幕画面，后台先做整屏检测。不阻塞。
    pub fn precompute_start(&self, session: u64, screen_rect: RECT, dpi: u32, image: Image) {
        let _ = self.tx.send(Cmd::PrecomputeStart {
            session,
            screen_rect,
            dpi,
            image,
        });
    }

    /// 框选拖动或松手时提示当前选区（虚拟桌面坐标），后台优先识别完整落入其中的行。
    pub fn precompute_hint(&self, session: u64, rect: RECT) {
        let _ = self.tx.send(Cmd::PrecomputeHint { session, rect });
    }

    /// 遮罩收起时取消预计算，立即释放整屏缓存。
    pub fn cancel_precompute(&self) {
        let _ = self.tx.send(Cmd::CancelPrecompute);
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

struct Precompute {
    session: u64,
    screen_rect: RECT,
    dpi: u32,
    image: Image,
    boxes: Option<Vec<[i32; 4]>>,
    /// 一个检测框可能识别出好几行（框里夹着图标时在图标处断开），也可能一行都没有
    recognized: HashMap<usize, Vec<ocr::Line>>,
    hint: Option<RECT>,
}

impl Precompute {
    fn new(session: u64, screen_rect: RECT, dpi: u32, image: Image) -> Self {
        Self {
            session,
            screen_rect,
            dpi,
            image,
            boxes: None,
            recognized: HashMap::new(),
            hint: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoxRel {
    Contained([i32; 4]),
    Edge([i32; 4]),
    Outside,
}

fn rect_fits_screen(sel: RECT, screen: RECT) -> bool {
    sel.left >= screen.left
        && sel.top >= screen.top
        && sel.right <= screen.right
        && sel.bottom <= screen.bottom
        && sel.right > sel.left
        && sel.bottom > sel.top
}

fn local_sel_in_screen(sel: RECT, screen: RECT) -> [i32; 4] {
    [
        sel.left - screen.left,
        sel.top - screen.top,
        sel.right - screen.left,
        sel.bottom - screen.top,
    ]
}

/// 屏幕内坐标的矩形换算成相对选区左上角的坐标。
fn to_sel(r: [i32; 4], local_sel: [i32; 4]) -> [i32; 4] {
    [
        r[0] - local_sel[0],
        r[1] - local_sel[1],
        r[2] - local_sel[0],
        r[3] - local_sel[1],
    ]
}

fn classify_box(b: [i32; 4], local_sel: [i32; 4]) -> BoxRel {
    if b[0] >= local_sel[0] && b[1] >= local_sel[1] && b[2] <= local_sel[2] && b[3] <= local_sel[3]
    {
        return BoxRel::Contained([
            b[0] - local_sel[0],
            b[1] - local_sel[1],
            b[2] - local_sel[0],
            b[3] - local_sel[1],
        ]);
    }
    let ix0 = b[0].max(local_sel[0]);
    let iy0 = b[1].max(local_sel[1]);
    let ix1 = b[2].min(local_sel[2]);
    let iy1 = b[3].min(local_sel[3]);
    if ix1 - ix0 >= 6 && iy1 - iy0 >= 6 {
        BoxRel::Edge([
            ix0 - local_sel[0],
            iy0 - local_sel[1],
            ix1 - local_sel[0],
            iy1 - local_sel[1],
        ])
    } else {
        BoxRel::Outside
    }
}

fn run(rx: Receiver<Cmd>, tx: Sender<Outcome>, notify: isize) {
    let mut engines = Engines::new();
    let mut precompute: Option<Precompute> = None;
    let mut pending: VecDeque<Cmd> = VecDeque::new();
    loop {
        while let Ok(cmd) = rx.try_recv() {
            pending.push_back(cmd);
        }
        if let Some(cmd) = pending.pop_front() {
            match cmd {
                Cmd::Quit => break,
                Cmd::Prepare => engines.prepare(),
                Cmd::PrecomputeStart {
                    session,
                    screen_rect,
                    dpi,
                    image,
                } => {
                    precompute = Some(Precompute::new(session, screen_rect, dpi, image));
                }
                Cmd::PrecomputeHint { session, rect } => {
                    if let Some(pc) = precompute.as_mut()
                        && pc.session == session
                    {
                        pc.hint = Some(rect);
                    }
                }
                Cmd::CancelPrecompute => {
                    precompute = None;
                }
                Cmd::Submit(job) => {
                    let (mut outcome, upgrade) = engines.process_job(&job, precompute.as_mut());
                    outcome.id = job.id;
                    if tx.send(outcome).is_err() {
                        break;
                    }
                    let hwnd = HWND(notify as *mut core::ffi::c_void);
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_APP_RESULT, WPARAM(0), LPARAM(0));
                    }
                    if let Some(up) = upgrade {
                        spawn_google_upgrade(up, tx.clone(), notify);
                    }
                }
            }
            continue;
        }

        if let Some(pc) = precompute.as_mut()
            && engines.step_precompute(pc)
        {
            continue;
        }

        let cmd = match engines.idle_timeout() {
            Some(wait) => match rx.recv_timeout(wait) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => {
                    if engines.release_idle() {
                        precompute = None;
                    }
                    // 主线程看 models_loaded()，两个都释放了才修剪工作集
                    let hwnd = HWND(notify as *mut core::ffi::c_void);
                    unsafe {
                        let _ =
                            PostMessageW(Some(hwnd), WM_APP_MODELS_RELEASED, WPARAM(0), LPARAM(0));
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            },
        };
        pending.push_back(cmd);
    }
}

struct UpgradeInput {
    id: u64,
    image: Image,
    blocks: Vec<Block>,
    paragraphs: Vec<Paragraph>,
    todo: Vec<usize>,
}

fn spawn_google_upgrade(up: UpgradeInput, tx: Sender<Outcome>, notify: isize) {
    let _ = std::thread::Builder::new()
        .name("translay-google".into())
        .spawn(move || {
            let t = Instant::now();
            let texts: Vec<String> = up
                .todo
                .iter()
                .map(|&i| up.paragraphs[i].source.clone())
                .collect();
            let outs = match crate::google::translate_batch(&texts) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[google] upgrade skipped: {e}");
                    return;
                }
            };
            let mut paragraphs = up.paragraphs;
            for (i, text) in up.todo.iter().copied().zip(outs) {
                let text = mt::fix_zh_punct(&text);
                paragraphs[i].target = if text.trim() != paragraphs[i].source.trim() {
                    Some(text)
                } else {
                    None
                };
            }
            if paragraphs.iter().all(|p| p.target.is_none()) {
                return;
            }
            let gfx = match Gfx::new() {
                Ok(g) => g,
                Err(e) => {
                    eprintln!("[google] gfx init failed: {e}");
                    return;
                }
            };
            let targets: Vec<Option<String>> =
                paragraphs.iter().map(|p| p.target.clone()).collect();
            let img = match paint::compose(&gfx, &up.image, &up.blocks, &targets) {
                Ok(img) => img,
                Err(e) => {
                    eprintln!("[google] paint failed: {e}");
                    return;
                }
            };
            eprintln!("[google] upgrade applied in {:.0}ms", elapsed_ms(t));
            let outcome = Outcome {
                id: up.id,
                paragraphs,
                image: Some(img),
                notice: None,
                is_upgrade: true,
            };
            if tx.send(outcome).is_ok() {
                let hwnd = HWND(notify as *mut core::ffi::c_void);
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_RESULT, WPARAM(0), LPARAM(0));
                }
            }
        });
}

/// 识别和翻译引擎，以及最后使用时间。测试直接调用 `process`，不经过线程。
struct Engines {
    ocr: Option<ocr::Engine>,
    mt: Option<(Arc<mt::Library>, mt::Translator)>,
    /// 翻译模型认识的英文词，判断单独一个词是不是名字用。随翻译模型加载和释放，读不到时不判断。
    vocab: Option<Vocab>,
    ocr_error: Option<String>,
    mt_error: Option<String>,
    /// 排译文图用。第一次用时建，不随空闲释放（很小）。
    gfx: Option<Gfx>,
    /// 各引擎最后使用时间，加载着时才有；到点释放。
    ocr_used: Option<Instant>,
    mt_used: Option<Instant>,
    /// 最后一次真的翻译（不随释放清空），决定弹出时要不要提前加载翻译模型。
    last_translate: Option<Instant>,
}

impl Engines {
    fn new() -> Self {
        Self {
            ocr: None,
            mt: None,
            vocab: None,
            ocr_error: None,
            mt_error: None,
            gfx: None,
            ocr_used: None,
            mt_used: None,
            last_translate: None,
        }
    }

    /// 弹出遮罩时调用：加载 OCR；最近翻译过的话把翻译模型也加载上。
    fn prepare(&mut self) {
        self.ensure_ocr();
        if self.last_translate.is_some_and(|t| t.elapsed() < MT_WARM) {
            self.ensure_mt();
        }
    }

    #[cfg(test)]
    fn ensure(&mut self) {
        self.ensure_ocr();
        self.ensure_mt();
    }

    fn ensure_ocr(&mut self) {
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
        if self.ocr.is_some() {
            self.ocr_used = Some(Instant::now());
        }
        self.update_loaded();
    }

    fn ensure_mt(&mut self) {
        if self.mt.is_none() {
            let t = Instant::now();
            match load_mt() {
                Ok(pair) => {
                    self.mt = Some(pair);
                    self.mt_error = None;
                    let path = models_dir()
                        .join("bergamot")
                        .join("enzh")
                        .join("srcvocab.enzh.spm");
                    self.vocab = Vocab::load(&path)
                        .inspect_err(|e| eprintln!("[worker] vocab: {e}"))
                        .ok();
                    let words = self.vocab.as_ref().map_or(0, Vocab::len);
                    eprintln!(
                        "[worker] mt loaded in {:.0}ms, vocab {words} words",
                        elapsed_ms(t)
                    );
                }
                Err(e) => {
                    eprintln!("[worker] mt load failed: {e}");
                    self.mt_error = Some(e);
                }
            }
        }
        if self.mt.is_some() {
            self.mt_used = Some(Instant::now());
        }
        self.update_loaded();
    }

    /// 加载失败时引擎是 None，没有东西要释放，也不开始计时
    fn update_loaded(&self) {
        MODELS_LOADED.store(self.ocr.is_some() || self.mt.is_some(), Ordering::Relaxed);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn process(&mut self, image: &Image, dpi: u32) -> Outcome {
        let rect = RECT {
            left: 0,
            top: 0,
            right: image.width as i32,
            bottom: image.height as i32,
        };
        let job = Job {
            id: 0,
            rect,
            image: Image {
                width: image.width,
                height: image.height,
                data: image.data.clone(),
            },
            dpi,
            online_mt: false,
        };
        self.process_job(&job, None).0
    }

    fn process_job(
        &mut self,
        job: &Job,
        precompute: Option<&mut Precompute>,
    ) -> (Outcome, Option<UpgradeInput>) {
        // 翻译模型等识别出要翻译的段落时再加载（translate_into），全是中日韩文字就不用加载
        self.ensure_ocr();
        let res = self.recognize(job, precompute);
        self.touch_ocr();
        res
    }

    /// 每次最多只推进一小步（整屏检测，或识别一个完整落入选区的行），以便随时被新命令抢占。
    fn step_precompute(&mut self, pc: &mut Precompute) -> bool {
        if pc.boxes.is_none() {
            self.ensure_ocr();
            let Some(engine) = self.ocr.as_mut() else {
                pc.boxes = Some(Vec::new());
                return false;
            };
            let view = ocr::Image {
                width: pc.image.width,
                height: pc.image.height,
                stride: pc.image.width as usize * 4,
                bgra: &pc.image.data,
            };
            let opts = ocr::Options {
                det_max_side: det_max_side(pc.image.width, pc.image.height, pc.dpi),
                ..ocr::Options::default()
            };
            let t = Instant::now();
            match engine.detect(&view, &opts) {
                Ok((rects, _)) => {
                    eprintln!(
                        "[worker] precompute det {}x{} dpi {} -> {} boxes in {:.0}ms",
                        pc.image.width,
                        pc.image.height,
                        pc.dpi,
                        rects.len(),
                        elapsed_ms(t)
                    );
                    crate::mem::log("after precompute det");
                    pc.boxes = Some(rects);
                }
                Err(e) => {
                    eprintln!("[worker] precompute det failed: {e}");
                    pc.boxes = Some(Vec::new());
                }
            }
            self.touch_ocr();
            return true;
        }

        let Some(hint) = pc.hint else {
            return false;
        };
        let Some(boxes) = pc.boxes.as_ref() else {
            return false;
        };
        let local_sel = local_sel_in_screen(hint, pc.screen_rect);
        let next = boxes
            .iter()
            .enumerate()
            .find(|(idx, b)| {
                !pc.recognized.contains_key(idx)
                    && matches!(classify_box(**b, local_sel), BoxRel::Contained(_))
            })
            .map(|(idx, b)| (idx, *b));
        let Some((idx, rect)) = next else {
            return false;
        };
        let Some(engine) = self.ocr.as_mut() else {
            return false;
        };
        let view = ocr::Image {
            width: pc.image.width,
            height: pc.image.height,
            stride: pc.image.width as usize * 4,
            bgra: &pc.image.data,
        };
        let opts = ocr::Options::default();
        let lines = match engine.recognize_rects(&view, &[rect], &opts) {
            Ok((lines, _)) => lines,
            Err(e) => {
                eprintln!("[worker] precompute rec failed: {e}");
                Vec::new()
            }
        };
        pc.recognized.insert(idx, lines);
        self.touch_ocr();
        true
    }

    fn recognize(
        &mut self,
        job: &Job,
        precompute: Option<&mut Precompute>,
    ) -> (Outcome, Option<UpgradeInput>) {
        let image = &job.image;
        let rect = job.rect;
        let dpi = job.dpi;
        let (w, h) = (image.width, image.height);
        let side = det_max_side(w, h, dpi);
        let Some(engine) = self.ocr.as_mut() else {
            let err = self
                .ocr_error
                .clone()
                .unwrap_or_else(|| "未知错误".to_string());
            eprintln!("[worker] {w}x{h} dpi {dpi} det_max_side {side} ocr unavailable: {err}");
            return (
                Outcome {
                    id: 0,
                    paragraphs: Vec::new(),
                    image: None,
                    notice: Some(format!("文字识别不可用：{err}")),
                    is_upgrade: false,
                },
                None,
            );
        };

        let view = ocr::Image {
            width: w,
            height: h,
            stride: w as usize * 4,
            bgra: &image.data,
        };
        let t = Instant::now();
        let recognized = if let Some(pc) = precompute
            && pc.boxes.is_some()
            && rect_fits_screen(rect, pc.screen_rect)
            && w == (rect.right - rect.left) as u32
            && h == (rect.bottom - rect.top) as u32
        {
            recognize_with_precompute(engine, &view, rect, pc)
        } else {
            let opts = ocr::Options {
                det_max_side: side,
                ..ocr::Options::default()
            };
            engine.recognize(&view, &opts).map(|(lines, _)| lines)
        };
        let ocr_ms = elapsed_ms(t);
        let lines = match recognized {
            Ok(v) => v,
            Err(e) => {
                eprintln!(
                    "[worker] {w}x{h} dpi {dpi} det_max_side {side} ocr failed in {ocr_ms:.0}ms: {e}"
                );
                return (
                    Outcome {
                        id: 0,
                        paragraphs: Vec::new(),
                        image: None,
                        notice: Some(format!("文字识别不可用：{e}")),
                        is_upgrade: false,
                    },
                    None,
                );
            }
        };

        let parts: Vec<Part<'_>> = lines
            .iter()
            .map(|line| Part {
                text: &line.text,
                rect: line.rect,
                trimmed: line.trimmed,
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
            return (
                Outcome {
                    id: 0,
                    paragraphs: Vec::new(),
                    image: None,
                    notice: Some("没有识别到文字".into()),
                    is_upgrade: false,
                },
                None,
            );
        }

        let mut paragraphs: Vec<Paragraph> = blocks
            .iter()
            .map(|b| Paragraph {
                source: b.source.clone(),
                target: None,
            })
            .collect();
        let mut todo: Vec<usize> = paragraphs
            .iter()
            .enumerate()
            .filter(|(_, p)| !para::skip_translation(&p.source))
            .map(|(i, _)| i)
            .collect();

        let (mt_note, mut notice) = self.translate_into(&mut paragraphs, &mut todo);
        let t = Instant::now();
        let painted = self.paint(image, &blocks, &paragraphs);
        let paint_ms = elapsed_ms(t);
        if notice.is_none() && painted.is_none() {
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
        let upgrade = if job.online_mt && !todo.is_empty() && painted.is_some() {
            Some(UpgradeInput {
                id: job.id,
                image: Image {
                    width: image.width,
                    height: image.height,
                    data: image.data.clone(),
                },
                blocks,
                paragraphs: paragraphs
                    .iter()
                    .map(|p| Paragraph {
                        source: p.source.clone(),
                        target: p.target.clone(),
                    })
                    .collect(),
                todo,
            })
        } else {
            None
        };
        (
            Outcome {
                id: 0,
                paragraphs,
                image: painted,
                notice,
                is_upgrade: false,
            },
            upgrade,
        )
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

    /// 需要翻译的段落一次送进去，翻译模型没加载就先加载。引擎不可用或出错时，所有 target 保持 None。
    /// 翻译模型不认识的单个词（名字）从 `todo` 里拿掉，在线增强也不翻它。
    fn translate_into(
        &mut self,
        paragraphs: &mut [Paragraph],
        todo: &mut Vec<usize>,
    ) -> (String, Option<String>) {
        if todo.is_empty() {
            return ("-".into(), None);
        }
        self.ensure_mt();
        self.last_translate = Some(Instant::now());
        if let Some(vocab) = &self.vocab {
            todo.retain(|&i| !vocab.unknown_name(&paragraphs[i].source));
            if todo.is_empty() {
                return ("-".into(), None);
            }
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

    fn touch_ocr(&mut self) {
        if self.ocr.is_some() {
            self.ocr_used = Some(Instant::now());
        }
    }

    /// 离最早到点的那个引擎还有多久；没有引擎加载着时为 None。
    fn idle_timeout(&self) -> Option<Duration> {
        let left = |used: Option<Instant>| used.map(|t| idle_after().saturating_sub(t.elapsed()));
        match (left(self.ocr_used), left(self.mt_used)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// 释放到点的引擎。返回 OCR 是否被释放（提前计算的缓存要跟着丢掉）。
    fn release_idle(&mut self) -> bool {
        let due = |used: Option<Instant>| used.is_some_and(|t| t.elapsed() >= idle_after());
        let ocr_due = due(self.ocr_used);
        if ocr_due {
            self.ocr = None;
            self.ocr_used = None;
            eprintln!("[worker] idle release: ocr");
        }
        if due(self.mt_used) {
            self.mt = None;
            self.vocab = None;
            self.mt_used = None;
            eprintln!("[worker] idle release: mt");
        }
        self.update_loaded();
        crate::mem::compact_heap();
        crate::mem::log("models released");
        ocr_due
    }
}

fn idle_after() -> Duration {
    static CELL: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *CELL.get_or_init(|| {
        std::env::var("TRANSLAY_IDLE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .map_or(IDLE, Duration::from_millis)
    })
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
    let lib = mt::Library::load(None).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("AVX2") {
            "需要 AVX2 处理器（当前 CPU 不支持本地翻译）".to_string()
        } else {
            msg
        }
    })?;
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

fn recognize_with_precompute(
    engine: &mut ocr::Engine,
    job_view: &ocr::Image<'_>,
    job_rect: RECT,
    pc: &mut Precompute,
) -> ocr::Result<Vec<ocr::Line>> {
    let boxes = pc.boxes.as_deref().unwrap_or(&[]);
    let local_sel = local_sel_in_screen(job_rect, pc.screen_rect);
    let pc_view = ocr::Image {
        width: pc.image.width,
        height: pc.image.height,
        stride: pc.image.width as usize * 4,
        bgra: &pc.image.data,
    };
    let rec_opts = ocr::Options::default();
    let mut lines = Vec::new();
    let mut hit = 0usize;
    let mut miss = 0usize;
    let mut edge = 0usize;

    for (idx, &b) in boxes.iter().enumerate() {
        match classify_box(b, local_sel) {
            // 识别结果的框可能比检测框窄（去掉了行首行尾的图标），用它自己的框，换算到选区坐标
            BoxRel::Contained(_) => {
                let found = match pc.recognized.get(&idx) {
                    Some(cached) => {
                        hit += 1;
                        cached
                    }
                    None => {
                        miss += 1;
                        let (out, _) = engine.recognize_rects(&pc_view, &[b], &rec_opts)?;
                        pc.recognized.entry(idx).or_insert(out)
                    }
                };
                lines.extend(found.iter().map(|line| ocr::Line {
                    text: line.text.clone(),
                    score: line.score,
                    rect: to_sel(line.rect, local_sel),
                    trimmed: line.trimmed,
                }));
            }
            BoxRel::Edge(rel_clip) => {
                edge += 1;
                let (out, _) = engine.recognize_rects(job_view, &[rel_clip], &rec_opts)?;
                lines.extend(out);
            }
            BoxRel::Outside => {}
        }
    }
    eprintln!("[worker] precompute reuse: hit {hit}, miss {miss}, edge {edge}");
    Ok(lines)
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

    static ENGINE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
        let _guard = ENGINE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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

    #[test]
    fn precompute_box_classification_and_shift() {
        let screen = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        let sel = RECT {
            left: 2020,
            top: 100,
            right: 2520,
            bottom: 400,
        };
        assert!(rect_fits_screen(sel, screen));
        let cross = RECT {
            left: 1900,
            top: 100,
            right: 2520,
            bottom: 400,
        };
        assert!(!rect_fits_screen(cross, screen));

        let local = local_sel_in_screen(sel, screen);
        assert_eq!(local, [100, 100, 600, 400]);

        // 完全在选区内
        assert_eq!(
            classify_box([120, 130, 300, 160], local),
            BoxRel::Contained([20, 30, 200, 60])
        );
        // 压到左边界，交集宽 20 >= 6
        assert_eq!(
            classify_box([80, 130, 120, 160], local),
            BoxRel::Edge([0, 30, 20, 60])
        );
        // 只擦边 4 像素，忽略
        assert_eq!(classify_box([80, 130, 104, 160], local), BoxRel::Outside);
        // 完全在外面
        assert_eq!(classify_box([10, 10, 80, 40], local), BoxRel::Outside);
    }

    #[test]
    fn precompute_matches_direct_process() {
        if !assets_ready() {
            eprintln!("跳过");
            return;
        }
        let _guard = ENGINE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../ocr/testdata/images/en-article.png"
        ));
        let (width, height, data) = load_png(&path).unwrap();
        let dpi = case_dpi("en-article");
        let full = Image {
            width,
            height,
            data,
        };
        let screen_rect = RECT {
            left: 100,
            top: 200,
            right: 100 + width as i32,
            bottom: 200 + height as i32,
        };

        let mut engines = Engines::new();
        let direct = engines.process(&full, dpi);

        let mut pc = Precompute::new(
            1,
            screen_rect,
            dpi,
            Image {
                width,
                height,
                data: full.data.clone(),
            },
        );
        pc.hint = Some(screen_rect);
        while engines.step_precompute(&mut pc) {}
        assert!(pc.boxes.as_ref().is_some_and(|b| !b.is_empty()));
        assert!(!pc.recognized.is_empty());

        let job = Job {
            id: 2,
            rect: screen_rect,
            image: full,
            dpi,
            online_mt: false,
        };
        let (via_pc, _) = engines.process_job(&job, Some(&mut pc));
        assert_eq!(via_pc.paragraphs.len(), direct.paragraphs.len());
        for (a, b) in via_pc.paragraphs.iter().zip(direct.paragraphs.iter()) {
            assert_eq!(a.source, b.source);
            assert_eq!(a.target, b.target);
        }
    }

    /// 译文图效果预览，写到 .delegate/tmp/preview-*.png：
    /// cargo test --release render_preview -- --ignored --nocapture
    /// 另外的图用环境变量 TRANSLAY_PREVIEW 给，分号分隔，按 96 DPI 处理（TRANSLAY_PREVIEW_DPI 可改）。
    /// 再给 TRANSLAY_PREVIEW_SEL=x0,y0,x1,y1 时，这些图当整屏：先整屏提前检测，再框选这块翻译，和真实流程一样。
    #[test]
    #[ignore]
    fn render_preview() {
        if !assets_ready() {
            eprintln!("跳过");
            return;
        }
        let _guard = ENGINE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
        // TRANSLAY_PREVIEW_DPI 改这些图的 DPI：比如 128 时检测缩到 0.75，和 2560 宽的屏幕整屏检测一样
        let preview_dpi = std::env::var("TRANSLAY_PREVIEW_DPI")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(96);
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
                    preview_dpi,
                ));
            }
        }
        let sel: Option<[i32; 4]> = std::env::var("TRANSLAY_PREVIEW_SEL").ok().map(|v| {
            let n: Vec<i32> = v.split(',').map(|x| x.trim().parse().unwrap()).collect();
            [n[0], n[1], n[2], n[3]]
        });
        for (name, image, dpi) in cases {
            if let Some(sel) =
                sel.filter(|_| !matches!(name.as_str(), "en-article" | "ui-small" | "zh-article"))
            {
                let full_rect = RECT {
                    left: 0,
                    top: 0,
                    right: image.width as i32,
                    bottom: image.height as i32,
                };
                let sel_rect = RECT {
                    left: sel[0],
                    top: sel[1],
                    right: sel[2],
                    bottom: sel[3],
                };
                let (sw, sh) = ((sel[2] - sel[0]) as u32, (sel[3] - sel[1]) as u32);
                let mut crop = Vec::with_capacity((sw * sh * 4) as usize);
                for y in sel[1]..sel[3] {
                    let start = (y as usize * image.width as usize + sel[0] as usize) * 4;
                    crop.extend_from_slice(&image.data[start..start + sw as usize * 4]);
                }
                let mut pc = Precompute::new(
                    1,
                    full_rect,
                    dpi,
                    Image {
                        width: image.width,
                        height: image.height,
                        data: image.data.clone(),
                    },
                );
                pc.hint = Some(sel_rect);
                while engines.step_precompute(&mut pc) {}
                let job = Job {
                    id: 2,
                    rect: sel_rect,
                    image: Image {
                        width: sw,
                        height: sh,
                        data: crop,
                    },
                    dpi,
                    online_mt: false,
                };
                let (out, _) = engines.process_job(&job, Some(&mut pc));
                for p in &out.paragraphs {
                    eprintln!("  {:?} -> {:?}", p.source, p.target);
                }
                if let Some(img) = &out.image {
                    crate::gfx::tests::save_png(
                        &crate::gfx::tests::tmp_dir().join(format!("preview-{name}-sel.png")),
                        img.width,
                        img.height,
                        &img.data,
                    );
                }
                continue;
            }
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
