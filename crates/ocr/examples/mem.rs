//! 模拟提前检测和一次翻译，打印每一步的提交内存和工作集。
//!
//! ```text
//! cargo run -p ocr --release --example mem -- --scheme baseline|a|b
//! cargo run -p ocr --release --example mem -- --scheme a --dump .delegate/tmp/dump-a.txt
//! ```
//!
//! `--scheme a`：检测跑完收缩 CPU 内存池。
//! `--scheme b`：检测会话不用内存池。
//! `--scheme e`：检测用按需扩容的内存池，跑完收缩（默认）。
//! 不带 `--scheme` 时是现状（内存池开着，检测后不收缩）。

#[path = "common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::time::Instant;

use ocr::{DetArena, Engine, Image, Options};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::GetCurrentProcess;

struct Args {
    models: PathBuf,
    images: PathBuf,
    scheme: Scheme,
    dump: Option<PathBuf>,
}

#[derive(Clone, Copy)]
enum Scheme {
    Baseline,
    A,
    B,
    E,
}

impl Scheme {
    fn name(self) -> &'static str {
        match self {
            Scheme::Baseline => "baseline",
            Scheme::A => "a",
            Scheme::B => "b",
            Scheme::E => "e",
        }
    }

    fn det_arena(self) -> DetArena {
        match self {
            Scheme::Baseline => DetArena::Keep,
            Scheme::A => DetArena::Shrink,
            Scheme::B => DetArena::Off,
            Scheme::E => DetArena::Exact,
        }
    }
}

struct Png {
    w: u32,
    h: u32,
    bgra: Vec<u8>,
}

struct Snap {
    private_mb: f64,
    peak_commit_mb: f64,
    ws_mb: f64,
    peak_ws_mb: f64,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse(std::env::args().skip(1))?;
    println!("scheme={}", args.scheme.name());
    if let Some(path) = &args.dump {
        let mut opts = options(args.scheme, 960);
        let mut engine = Engine::new(&args.models, &opts).map_err(|e| e.to_string())?;
        opts.det_max_side = 960;
        dump(&mut engine, &opts, &args.images, path)?;
        return Ok(());
    }

    let snap0 = snap()?;
    print_step("1 startup", 0.0, &snap0);

    let ui = load_png(&args.images, "fullscreen-ui-1x.png")?;
    let doc = load_png(&args.images, "fullscreen-doc.png")?;
    let article = load_png(&args.images, "en-article.png")?;

    let mut opts = options(args.scheme, 960);
    let t = Instant::now();
    let mut engine = Engine::new(&args.models, &opts).map_err(|e| e.to_string())?;
    print_step("2 engine", ms(t), &snap()?);

    opts.det_max_side = 1920;
    let (boxes, det_ms) = detect(&mut engine, &ui, &opts)?;
    print_step(&format!("3 det_ui boxes={boxes}"), det_ms, &snap()?);

    opts.det_max_side = 1600;
    let (boxes, det_ms) = detect(&mut engine, &doc, &opts)?;
    print_step(&format!("4 det_doc boxes={boxes}"), det_ms, &snap()?);

    let (lines, rec_ms) = recognize(&mut engine, &article, &opts)?;
    print_step(&format!("5 rec_article lines={lines}"), rec_ms, &snap()?);

    let mut ui_ms = Vec::with_capacity(4);
    let mut doc_ms = Vec::with_capacity(4);
    let mut rec_ms_hot = Vec::with_capacity(4);
    for i in 1..=4 {
        opts.det_max_side = 1920;
        let (boxes, det_ms) = detect(&mut engine, &ui, &opts)?;
        ui_ms.push(det_ms);
        print_step(&format!("6.{i} det_ui boxes={boxes}"), det_ms, &snap()?);

        opts.det_max_side = 1600;
        let (boxes, det_ms) = detect(&mut engine, &doc, &opts)?;
        doc_ms.push(det_ms);
        print_step(&format!("6.{i} det_doc boxes={boxes}"), det_ms, &snap()?);

        let (lines, rec_ms) = recognize(&mut engine, &article, &opts)?;
        rec_ms_hot.push(rec_ms);
        print_step(
            &format!("6.{i} rec_article lines={lines}"),
            rec_ms,
            &snap()?,
        );
    }
    let after = snap()?;
    println!(
        "6 median det_ui={:.1} det_doc={:.1} rec={:.1} private={:.1} peak_commit={:.1} ws={:.1} peak_ws={:.1}",
        common::median(&ui_ms),
        common::median(&doc_ms),
        common::median(&rec_ms_hot),
        after.private_mb,
        after.peak_commit_mb,
        after.ws_mb,
        after.peak_ws_mb
    );

    drop(engine);
    print_step("7 drop", 0.0, &snap()?);
    Ok(())
}

fn options(scheme: Scheme, det_max_side: u32) -> Options {
    Options {
        det_max_side,
        det_arena: scheme.det_arena(),
        ..Options::default()
    }
}

fn load_png(dir: &Path, name: &str) -> Result<Png, String> {
    let (w, h, bgra) = common::load_png(&dir.join(name))?;
    Ok(Png { w, h, bgra })
}

fn view(img: &Png) -> Image<'_> {
    Image {
        width: img.w,
        height: img.h,
        stride: img.w as usize * 4,
        bgra: &img.bgra,
    }
}

fn detect(engine: &mut Engine, img: &Png, opts: &Options) -> Result<(usize, f64), String> {
    let (rects, timing) = engine.detect(&view(img), opts).map_err(|e| e.to_string())?;
    Ok((rects.len(), timing.total))
}

fn recognize(engine: &mut Engine, img: &Png, opts: &Options) -> Result<(usize, f64), String> {
    let (lines, timing) = engine
        .recognize(&view(img), opts)
        .map_err(|e| e.to_string())?;
    Ok((lines.len(), timing.total))
}

fn dump(engine: &mut Engine, opts: &Options, images: &Path, path: &Path) -> Result<(), String> {
    let cases_path = images
        .parent()
        .ok_or("images 目录没有上一级")?
        .join("cases.json");
    let cases = common::load_cases(&cases_path)?;
    let mut text = String::new();
    for case in &cases {
        let file = Path::new(&case.image)
            .file_name()
            .ok_or_else(|| format!("{} 没有文件名", case.image))?;
        let img = load_png(images, &file.to_string_lossy())?;
        let (lines, _) = engine
            .recognize(&view(&img), opts)
            .map_err(|e| e.to_string())?;
        for line in lines {
            text.push_str(&format!(
                "{}\t{},{},{},{}\t{}\n",
                case.name, line.rect[0], line.rect[1], line.rect[2], line.rect[3], line.text
            ));
        }
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())?;
    eprintln!("wrote {}", path.display());
    Ok(())
}

fn print_step(label: &str, elapsed: f64, s: &Snap) {
    println!(
        "{label} private={:.1} peak_commit={:.1} ws={:.1} peak_ws={:.1} ms={elapsed:.1}",
        s.private_mb, s.peak_commit_mb, s.ws_mb, s.peak_ws_mb
    );
}

fn snap() -> Result<Snap, String> {
    let mut info = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..PROCESS_MEMORY_COUNTERS_EX::default()
    };
    unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut info as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            info.cb,
        )
        .map_err(|e| e.to_string())?;
    }
    let mb = 1024.0 * 1024.0;
    Ok(Snap {
        private_mb: info.PrivateUsage as f64 / mb,
        peak_commit_mb: info.PeakPagefileUsage as f64 / mb,
        ws_mb: info.WorkingSetSize as f64 / mb,
        peak_ws_mb: info.PeakWorkingSetSize as f64 / mb,
    })
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        models: PathBuf::from("models/ppocrv5"),
        images: PathBuf::from("crates/ocr/testdata/images"),
        scheme: Scheme::Baseline,
        dump: None,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--models" => out.models = PathBuf::from(need(&mut args, &flag)?),
            "--images" => out.images = PathBuf::from(need(&mut args, &flag)?),
            "--scheme" => out.scheme = parse_scheme(&need(&mut args, &flag)?)?,
            "--dump" => out.dump = Some(PathBuf::from(need(&mut args, &flag)?)),
            other => return Err(format!("未知参数 {other}")),
        }
    }
    Ok(out)
}

fn parse_scheme(s: &str) -> Result<Scheme, String> {
    match s {
        "baseline" => Ok(Scheme::Baseline),
        "a" => Ok(Scheme::A),
        "b" => Ok(Scheme::B),
        "e" => Ok(Scheme::E),
        other => Err(format!("未知方案 {other}，可用 baseline、a、b、e")),
    }
}

fn need(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} 缺少取值"))
}
