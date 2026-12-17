//! 按主程序的顺序加载两个模型、做一次整屏检测、识别一段、翻译一段，打印每一步的内存。
//! 不弹窗口、不动键鼠，用来对比压内存的方案。
//!
//! ```text
//! cargo run -p translay --release --example models_mem
//! cargo run -p translay --release --example models_mem -- --runs 5
//! cargo run -p translay --release --example models_mem -- --exact   # 检测内存池按需扩容
//! cargo run -p translay --release --example models_mem -- --pow2    # 检测内存池按 2 的幂扩容
//! cargo run -p translay --release --example models_mem -- --mt-override "workspace: 16"
//! ```
//!
//! 每一步打印：私有提交、历史峰值提交、工作集、历史峰值工作集、耗时（毫秒）。
//! 最后打印 `--runs` 轮热运行的检测、识别、翻译中位数。

use std::path::{Path, PathBuf};
use std::time::Instant;

use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation,
};

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut runs = 3usize;
    let mut base = ocr::Options::default();
    let mut mt_override: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--runs" => {
                runs = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--runs 要一个数字")?;
            }
            "--exact" => base.det_arena = ocr::DetArena::Exact,
            "--pow2" => base.det_arena = ocr::DetArena::Shrink,
            "--mt-override" => {
                mt_override = Some(args.next().ok_or("--mt-override 要一个值")?);
            }
            other => return Err(format!("未知参数 {other}")),
        }
    }

    disable_power_throttling();
    let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let images = root.join("crates/ocr/testdata/images");
    let screen = load_png(&images.join("fullscreen-ui-1x.png"))?;
    let article = load_png(&images.join("en-article.png"))?;
    step("1 start (images decoded)", 0.0);

    println!(
        "det_arena={:?} mt_override={:?}",
        base.det_arena, mt_override
    );
    let t = Instant::now();
    let mut ocr =
        ocr::Engine::new(&root.join("models/ppocrv5"), &base).map_err(|e| e.to_string())?;
    step("2 ocr loaded", ms(t));

    let t = Instant::now();
    let lib = mt::Library::load(None).map_err(|e| e.to_string())?;
    let config = root.join("models/bergamot/enzh/config.yml");
    let translator =
        mt::Translator::new(&lib, &config, mt_override.as_deref(), 1).map_err(|e| e.to_string())?;
    step("3 mt loaded", ms(t));

    let det_opts = ocr::Options {
        det_max_side: 1920,
        ..base
    };
    let (det_ms, boxes) = detect(&mut ocr, &screen, &det_opts)?;
    step(&format!("4 det 1920 boxes={boxes}"), det_ms);

    let (rec_ms, lines) = recognize(&mut ocr, &article)?;
    step(&format!("5 rec article lines={}", lines.len()), rec_ms);

    let (mt_ms, chars) = translate(&translator, &lines)?;
    step(&format!("6 mt chars={chars}"), mt_ms);

    let mut det_hot = Vec::new();
    let mut rec_hot = Vec::new();
    let mut mt_hot = Vec::new();
    for _ in 0..runs {
        det_hot.push(detect(&mut ocr, &screen, &det_opts)?.0);
        let (rec_ms, lines) = recognize(&mut ocr, &article)?;
        rec_hot.push(rec_ms);
        mt_hot.push(translate(&translator, &lines)?.0);
    }
    step(&format!("7 after {runs} hot runs"), 0.0);
    println!(
        "hot median: det {:.1} ms, rec {:.1} ms, mt {:.1} ms",
        median(&mut det_hot),
        median(&mut rec_hot),
        median(&mut mt_hot)
    );

    drop(ocr);
    step("8 ocr dropped", 0.0);
    drop(translator);
    drop(lib);
    step("9 mt dropped", 0.0);
    Ok(())
}

struct Png {
    w: u32,
    h: u32,
    bgra: Vec<u8>,
}

fn view(img: &Png) -> ocr::Image<'_> {
    ocr::Image {
        width: img.w,
        height: img.h,
        stride: img.w as usize * 4,
        bgra: &img.bgra,
    }
}

fn detect(
    engine: &mut ocr::Engine,
    img: &Png,
    opts: &ocr::Options,
) -> Result<(f64, usize), String> {
    let t = Instant::now();
    let (rects, _) = engine.detect(&view(img), opts).map_err(|e| e.to_string())?;
    Ok((ms(t), rects.len()))
}

fn recognize(engine: &mut ocr::Engine, img: &Png) -> Result<(f64, Vec<String>), String> {
    let t = Instant::now();
    let (lines, _) = engine
        .recognize(&view(img), &ocr::Options::default())
        .map_err(|e| e.to_string())?;
    Ok((ms(t), lines.into_iter().map(|l| l.text).collect()))
}

fn translate(tr: &mt::Translator, lines: &[String]) -> Result<(f64, usize), String> {
    let text = lines.join(" ");
    let t = Instant::now();
    let out = tr
        .translate(&[text.as_str()], false)
        .map_err(|e| e.to_string())?;
    Ok((ms(t), out.iter().map(|s| s.chars().count()).sum()))
}

fn load_png(path: &Path) -> Result<Png, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("PNG 太大")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width, info.height);
    let channels = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Grayscale => 1,
        png::ColorType::Indexed => return Err("索引色 PNG 应已展开".into()),
    };
    let mut bgra = Vec::with_capacity(w as usize * h as usize * 4);
    for px in buf[..info.buffer_size()].chunks_exact(channels) {
        let (r, g, b) = match channels {
            1 | 2 => (px[0], px[0], px[0]),
            _ => (px[0], px[1], px[2]),
        };
        bgra.extend_from_slice(&[b, g, r, 255]);
    }
    Ok(Png { w, h, bgra })
}

fn step(label: &str, elapsed: f64) {
    let mut c = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: c 按 cb 声明的大小初始化，PROCESS_MEMORY_COUNTERS_EX 以 PROCESS_MEMORY_COUNTERS 开头。
    let ok = unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast(), c.cb).as_bool()
    };
    if !ok {
        println!("{label}: 读不到内存");
        return;
    }
    let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
    println!(
        "{label:<28} private {:7.1} | peak {:7.1} | ws {:7.1} | peak ws {:7.1} | {elapsed:7.1} ms",
        mb(c.PrivateUsage),
        mb(c.PeakPagefileUsage),
        mb(c.WorkingSetSize),
        mb(c.PeakWorkingSetSize)
    );
}

/// 和主程序一样关掉节能调度，否则在后台的控制台里推理会被放到能效核上、慢好几倍。
fn disable_power_throttling() {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: state 是合法的 PROCESS_POWER_THROTTLING_STATE，大小如实传入。
    let _ = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
