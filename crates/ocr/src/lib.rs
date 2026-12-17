//! PP-OCRv5 文字识别（检测 + 识别），基于 ONNX Runtime。

mod arena;
mod det;
mod error;
pub mod eval;
mod rec;
mod resize;

pub use error::{Error, Result};
pub use eval::{cer, normalize};

use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use ndarray::Array4;
use ort::memory::Allocator;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{Tensor, TensorRef};

use error::lift;
use rec::Sample;

/// 一张 BGRA8 图片（和截屏得到的格式一样），每行 stride 字节
pub struct Image<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub bgra: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Cpu,
    #[cfg(feature = "directml")]
    DirectMl,
}

/// 检测会话怎么用 CPU 内存池。识别会话仍看 `arena` 和 `mem_pattern`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetArena {
    /// 用内存池，检测结束后不收缩
    Keep,
    /// 用内存池，每次检测后把 CPU 池收缩掉
    Shrink,
    /// 检测会话不用内存池，并关掉 memory pattern
    Off,
    /// 检测用注册到 Environment 的内存池，按请求的大小扩容（不按 2 的幂翻倍），每次检测后收缩。
    /// 整屏检测时的峰值提交比 `Shrink` 少约 180MB（实际写到的物理内存差不多，只少二十来 MB）
    Exact,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub backend: Backend,
    /// 推理线程数（intra-op）。实测 8 最快；多开几个会话并行反而更慢、更占内存
    pub threads: usize,
    /// 线程池空闲时是否自旋等待
    pub spin: bool,
    /// 检测输入最长边上限，0 表示不缩小（但不超过 4000）
    pub det_max_side: u32,
    pub bin_thresh: f32,
    pub box_thresh: f32,
    pub unclip_ratio: f32,
    /// 识别一批几行。实测 1 最好：一批里每行都要补到最宽那行，白算很多
    pub rec_batch: usize,
    /// 识别输入至少多宽，短词右边补到这个宽度。PaddleOCR 用 320
    pub rec_min_width: u32,
    /// 识别平均置信度低于它的行丢掉
    pub score_thresh: f32,
    /// CPU 后端是否用 ONNX Runtime 的内存池。关掉省内存，但识别慢 3–4 倍
    pub arena: bool,
    /// 是否按输入尺寸缓存内存规划（输入尺寸经常变时会越攒越多）
    pub mem_pattern: bool,
    /// 检测会话的 CPU 内存池。在 `Engine::new` 时生效
    pub det_arena: DetArena,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            backend: Backend::Cpu,
            threads: std::thread::available_parallelism().map_or(4, |n| n.get().min(8)),
            spin: false,
            det_max_side: 960,
            bin_thresh: 0.3,
            box_thresh: 0.6,
            unclip_ratio: 1.5,
            rec_batch: 1,
            rec_min_width: 320,
            score_thresh: 0.5,
            arena: true,
            mem_pattern: false,
            det_arena: DetArena::Exact,
        }
    }
}

/// x0, y0, x1, y1，原图像素，x1/y1 不含
pub struct Line {
    pub text: String,
    pub score: f32,
    pub rect: [i32; 4],
    /// 框的左右收窄过：检测框里还框着图标（被去掉了，或读成了空格），框高可能是图标撑出来的
    pub trimmed: bool,
}

/// 各阶段耗时，毫秒
#[derive(Default, Clone, Copy)]
pub struct Timing {
    pub det_pre: f64,
    pub det_run: f64,
    pub det_post: f64,
    pub rec_pre: f64,
    pub rec_run: f64,
    pub total: f64,
}

pub struct Engine {
    /// 会话里已经克隆了一份。ORT 每个进程只能建一个 Environment，这里再留一份。
    #[allow(dead_code)]
    env: ort::environment::Environment,
    det: Session,
    rec: Session,
    /// 放在会话后面：会话先释放，再注销池子
    #[allow(dead_code)]
    env_arena: Option<arena::EnvArena>,
    dict: Vec<String>,
    det_load_ms: f64,
    rec_load_ms: f64,
    /// 检测的 `session.run` 是否带内存池收缩
    det_shrink: bool,
}

fn shared_env() -> Result<ort::environment::Environment> {
    // 建过之后即使释放也不能再建，所以第一次的环境留在进程里复用。
    static CELL: OnceLock<std::result::Result<ort::environment::Environment, String>> =
        OnceLock::new();
    let slot = CELL.get_or_init(|| {
        ort::init()
            .with_name("translay-ocr")
            .build()
            .map_err(|e| e.to_string())
    });
    match slot {
        Ok(env) => Ok(env.clone()),
        Err(message) => Err(Error(message.clone())),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionRole {
    Det,
    Rec,
}

fn session(
    env: &ort::environment::Environment,
    path: &Path,
    opts: &Options,
    role: SessionRole,
    env_arena: bool,
) -> Result<Session> {
    // 识别的行按宽度从窄到宽依次跑，每行都比前一行大一点：按需扩容的池子会每行新开一块，
    // 常驻反而更多，所以 env_arena 只给检测用
    let mut builder = lift(Session::builder(env))?;
    builder = lift(builder.with_intra_threads(opts.threads))?;
    builder = lift(builder.with_inter_threads(1))?;
    builder = lift(builder.with_optimization_level(GraphOptimizationLevel::All))?;
    if !opts.spin {
        builder = lift(builder.with_intra_op_spinning(false))?;
        builder = lift(builder.with_inter_op_spinning(false))?;
    }
    // 检测可以单独关掉内存池；识别沿用 arena / mem_pattern
    let det_off = role == SessionRole::Det && opts.det_arena == DetArena::Off;
    let mem_pattern = opts.mem_pattern && !det_off;
    let arena = opts.arena && !det_off;
    if !mem_pattern {
        builder = lift(builder.with_memory_pattern(false))?;
    }
    if !arena && opts.backend == Backend::Cpu {
        // 不用内存池：每次推理的中间结果用完就还给系统，常驻时内存不会停在最大那次的水平
        builder = lift(builder.with_memory_pattern(false))?;
        builder = lift(builder.with_execution_providers([
            ort::ep::CPU::default().with_arena_allocator(false).build(),
        ]))?;
    }
    if arena && env_arena {
        builder = lift(builder.with_env_allocators())?;
    }
    #[cfg(feature = "directml")]
    if opts.backend == Backend::DirectMl {
        builder = lift(builder.with_memory_pattern(false))?;
        builder = lift(builder.with_parallel_execution(false))?;
        builder = lift(builder.with_execution_providers([ort::ep::DirectML::default().build()]))?;
    }
    lift(builder.commit_from_file(path))
}

fn load_dict(path: &Path) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(path)?;
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    if lines.len() != 18383 {
        return Err(Error(format!(
            "dict.txt 应有 18383 行，实际 {}",
            lines.len()
        )));
    }
    Ok(lines)
}

fn check_image(img: &Image<'_>) -> Result<()> {
    if img.width == 0 || img.height == 0 {
        return Err(Error("图片宽或高为 0".into()));
    }
    let row = img.width as usize * 4;
    if img.stride < row {
        return Err(Error("stride 小于一行的字节数".into()));
    }
    let need = img.stride * (img.height as usize - 1) + row;
    if img.bgra.len() < need {
        return Err(Error("图片缓冲区太短".into()));
    }
    Ok(())
}

fn elapsed_ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// 在 ORT 输出的切片上做后处理。`shrink_cpu_arena` 只给检测用，识别不要开。
fn run_f32<R>(
    session: &mut Session,
    data: Vec<f32>,
    shape: [usize; 4],
    shrink_cpu_arena: bool,
    use_output: impl FnOnce(&[i64], &[f32]) -> Result<R>,
) -> Result<R> {
    if shrink_cpu_arena {
        return run_det_shrink(session, data, shape, use_output);
    }
    let array = lift(Array4::from_shape_vec(shape, data))?;
    let input = lift(TensorRef::from_array_view(&array))?;
    let outputs = lift(session.run(ort::inputs![input]))?;
    let (out_shape, slice) = lift(outputs[0].try_extract_tensor::<f32>())?;
    use_output(out_shape, slice)
}

/// 检测：跑完把 CPU 内存池收缩掉。
///
/// 收缩发生在 `Run` 返回之前。普通的 `run` 让 ORT 从池子里给输出（整张概率图）分内存，收缩时它还活着，
/// 它所在的那块区域（往往是几十 MB 的中间张量留下的空位）就还不回去，每次检测后都会残留三十多 MB。
/// 所以输入用自己的 Vec、输出用 ORT 默认分配器（不走内存池）预先分好，通过 IoBinding 绑定，
/// 收缩时池子里已经没有活着的张量，能整块还给系统。
fn run_det_shrink<R>(
    session: &mut Session,
    data: Vec<f32>,
    shape: [usize; 4],
    use_output: impl FnOnce(&[i64], &[f32]) -> Result<R>,
) -> Result<R> {
    let input_name = session.inputs()[0].name().to_string();
    let output_name = session.outputs()[0].name().to_string();
    // 自己持有数据的张量，绑定时不会再复制一份
    let input = lift(Tensor::from_array((shape, data)))?;
    let output = lift(Tensor::<f32>::new(
        &Allocator::default(),
        [1, 1, shape[2], shape[3]],
    ))?;
    let mut binding = lift(session.create_binding())?;
    lift(binding.bind_input(&input_name, &input))?;
    lift(binding.bind_output(&output_name, output))?;
    let mut run = lift(ort::session::RunOptions::new())?;
    lift(run.set("memory.enable_memory_arena_shrinkage", "cpu:0"))?;
    let outputs = lift(session.run_binding_with_options(&binding, &run))?;
    let (out_shape, slice) = lift(outputs[0].try_extract_tensor::<f32>())?;
    use_output(out_shape, slice)
}

fn decode_rec(
    session: &mut Session,
    dict: &[String],
    tensor: Vec<f32>,
    n: usize,
    width: u32,
) -> Result<Vec<rec::Decoded>> {
    run_f32(
        session,
        tensor,
        [n, 3, 48, width as usize],
        false,
        |shape, data| rec::decode_batch(data, shape, dict),
    )
}

/// 一段文字的框：行中间的图标把一行拆成几段，或者去掉了行首行尾的图标时，左右边界收到这段文字上。
/// 时间步按识别输入的宽度均分：输入是把框等比缩到高 48、右边补齐到 `batch_width`。
/// 竖排的框转过 90° 识别，时间步对应的是 y，不收。
fn segment_rect(sample: &Sample, seg: &rec::Segment, steps: usize, batch_width: u32) -> [i32; 4] {
    let mut rect = sample.rect;
    if sample.rotated || steps == 0 || (seg.left.is_none() && seg.right.is_none()) {
        return rect;
    }
    let ratio = f64::from(sample.width) / f64::from(sample.height);
    let lw = ((48.0 * ratio).ceil() as u32).clamp(1, batch_width);
    let px_per_step = f64::from(batch_width) / steps as f64;
    let scale = f64::from(sample.width) / f64::from(lw);
    let x0 = f64::from(sample.rect[0]);
    let to_x = |step: f32| (x0 + f64::from(step) * px_per_step * scale).round() as i32;
    // 只因为空格收的边界，要空出半个框高以上才收：图标读成空格时空出一个图标宽，
    // 正常行首行尾框留的空白只有几个像素
    let far = |px: i32| f64::from(px) >= 0.5 * f64::from(sample.rect[3] - sample.rect[1]);
    if let Some(step) = seg.left {
        let x = to_x(step).clamp(sample.rect[0], sample.rect[2] - 1);
        if !seg.left_soft || far(x - sample.rect[0]) {
            rect[0] = x;
        }
    }
    if let Some(step) = seg.right {
        let x = to_x(step).clamp(rect[0] + 1, sample.rect[2]);
        if !seg.right_soft || far(sample.rect[2] - x) {
            rect[2] = x;
        }
    }
    rect
}

impl Engine {
    pub fn new(models_dir: &Path, opts: &Options) -> Result<Engine> {
        let env = shared_env()?;
        let env_arena =
            if opts.det_arena == DetArena::Exact && opts.arena && opts.backend == Backend::Cpu {
                Some(arena::EnvArena::acquire(&env)?)
            } else {
                None
            };
        let use_env = env_arena.is_some();
        let t = Instant::now();
        let det = session(
            &env,
            &models_dir.join("det.onnx"),
            opts,
            SessionRole::Det,
            use_env,
        )?;
        let det_load_ms = elapsed_ms(t);
        let t = Instant::now();
        let rec = session(
            &env,
            &models_dir.join("rec.onnx"),
            opts,
            SessionRole::Rec,
            false,
        )?;
        let rec_load_ms = elapsed_ms(t);
        let dict = load_dict(&models_dir.join("dict.txt"))?;
        Ok(Engine {
            env,
            det,
            rec,
            env_arena,
            dict,
            det_load_ms,
            rec_load_ms,
            det_shrink: matches!(opts.det_arena, DetArena::Shrink | DetArena::Exact),
        })
    }

    /// 仅运行文字检测，返回按阅读顺序排好的像素矩形 `[x0, y0, x1, y1]` 与检测阶段耗时
    pub fn detect(&mut self, img: &Image<'_>, opts: &Options) -> Result<(Vec<[i32; 4]>, Timing)> {
        let start = Instant::now();
        check_image(img)?;
        let t = Instant::now();
        let prep = det::prepare(img, opts.det_max_side);
        let det_pre = elapsed_ms(t);
        let height = prep.height;
        let width = prep.width;
        let valid_w = prep.valid_w;
        let valid_h = prep.valid_h;
        let scale = prep.scale;
        let shrink = self.det_shrink;
        let mut det_post = 0.0;
        let t = Instant::now();
        let boxes = run_f32(
            &mut self.det,
            prep.data,
            [1, 3, height as usize, width as usize],
            shrink,
            |shape, prob| {
                if shape.len() != 4 || shape[2] != i64::from(height) || shape[3] != i64::from(width)
                {
                    return Err(Error(format!(
                        "检测输出形状 {shape:?} 与输入 1x3x{height}x{width} 不符"
                    )));
                }
                let tp = Instant::now();
                let boxes = det::postprocess(
                    prob,
                    width as usize,
                    valid_w as usize,
                    valid_h as usize,
                    &det::PostParams {
                        scale,
                        img_w: img.width,
                        img_h: img.height,
                        bin_thresh: opts.bin_thresh,
                        box_thresh: opts.box_thresh,
                        unclip_ratio: opts.unclip_ratio,
                    },
                );
                det_post = elapsed_ms(tp);
                Ok(boxes)
            },
        )?;
        let det_run = elapsed_ms(t) - det_post;
        let rects = boxes.into_iter().map(|b| b.rect).collect();
        Ok((
            rects,
            Timing {
                det_pre,
                det_run,
                det_post,
                total: elapsed_ms(start),
                ..Timing::default()
            },
        ))
    }

    /// 对指定的像素矩形 `[x0, y0, x1, y1]` 逐框裁剪并识别，保持输入顺序（跳过空白或低置信度行）。
    /// 框里夹着图标时一个框可能出好几行（图标处断开，各有各的框）
    pub fn recognize_rects(
        &mut self,
        img: &Image<'_>,
        rects: &[[i32; 4]],
        opts: &Options,
    ) -> Result<(Vec<Line>, Timing)> {
        let start = Instant::now();
        check_image(img)?;
        if rects.is_empty() {
            return Ok((Vec::new(), Timing::default()));
        }
        let t = Instant::now();
        let samples = rec::crop_rects(img, rects);
        let mut rec_pre = elapsed_ms(t);
        let (lines, pre2, rec_run) = self.recognize_samples(samples, opts)?;
        rec_pre += pre2;
        Ok((
            lines,
            Timing {
                rec_pre,
                rec_run,
                total: elapsed_ms(start),
                ..Timing::default()
            },
        ))
    }

    /// 检测 + 识别，结果按阅读顺序
    pub fn recognize(&mut self, img: &Image<'_>, opts: &Options) -> Result<(Vec<Line>, Timing)> {
        let start = Instant::now();
        let (rects, det_timing) = self.detect(img, opts)?;
        let (lines, rec_timing) = self.recognize_rects(img, &rects, opts)?;
        Ok((
            lines,
            Timing {
                det_pre: det_timing.det_pre,
                det_run: det_timing.det_run,
                det_post: det_timing.det_post,
                rec_pre: rec_timing.rec_pre,
                rec_run: rec_timing.rec_run,
                total: elapsed_ms(start),
            },
        ))
    }

    /// 跳过检测，把整张图当成一行直接识别。图要裁得紧贴文字，上下留白多了字会被缩小、认错
    pub fn recognize_line(
        &mut self,
        img: &Image<'_>,
        opts: &Options,
    ) -> Result<(Vec<Line>, Timing)> {
        let start = Instant::now();
        check_image(img)?;
        let t = Instant::now();
        let sample = rec::whole_image(img);
        let mut rec_pre = elapsed_ms(t);
        let (lines, pre2, rec_run) = self.recognize_samples(vec![sample], opts)?;
        rec_pre += pre2;
        Ok((
            lines,
            Timing {
                rec_pre,
                rec_run,
                total: elapsed_ms(start),
                ..Timing::default()
            },
        ))
    }

    /// 两个模型各自的加载耗时（毫秒）
    pub fn load_ms(&self) -> (f64, f64) {
        (self.det_load_ms, self.rec_load_ms)
    }

    fn recognize_samples(
        &mut self,
        mut samples: Vec<Sample>,
        opts: &Options,
    ) -> Result<(Vec<Line>, f64, f64)> {
        samples.retain(|s| s.width > 0 && s.height > 0);
        samples.sort_by(|a, b| {
            let ra = a.width as f64 / a.height as f64;
            let rb = b.width as f64 / b.height as f64;
            ra.total_cmp(&rb)
        });
        let batch = opts.rec_batch.max(1);
        let mut rec_pre = 0.0;
        let mut rec_run = 0.0;
        let mut pending = Vec::new();
        for chunk in samples.chunks(batch) {
            let t = Instant::now();
            let (tensor, width) = rec::make_tensor(chunk, opts.rec_min_width);
            rec_pre += elapsed_ms(t);
            let t = Instant::now();
            let decoded = decode_rec(&mut self.rec, &self.dict, tensor, chunk.len(), width)?;
            rec_run += elapsed_ms(t);
            if decoded.len() != chunk.len() {
                return Err(Error(format!(
                    "识别输出条数 {} 与输入 {} 不符",
                    decoded.len(),
                    chunk.len()
                )));
            }
            for (sample, d) in chunk.iter().zip(decoded) {
                for seg in d.segments {
                    if seg.text.is_empty() || seg.score < opts.score_thresh {
                        continue;
                    }
                    let rect = segment_rect(sample, &seg, d.steps, width);
                    pending.push((
                        sample.index,
                        Line {
                            text: seg.text,
                            score: seg.score,
                            rect,
                            trimmed: rect != sample.rect,
                        },
                    ));
                }
            }
        }
        pending.sort_by_key(|(index, _)| *index);
        let lines = pending.into_iter().map(|(_, line)| line).collect();
        Ok((lines, rec_pre, rec_run))
    }
}
