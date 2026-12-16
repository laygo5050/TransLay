//! Windows.Media.Ocr 对照。en-US 和 zh-Hans-CN 各跑一遍。

#[path = "common/mod.rs"]
mod common;

use std::path::PathBuf;
use std::time::Instant;

use common::Case;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;
use windows::core::HSTRING;

struct Args {
    cases: PathBuf,
    runs: usize,
    only: Vec<String>,
    verbose: bool,
    out: PathBuf,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse(std::env::args().skip(1))?;
    let cases = common::load_cases(&args.cases)?;
    let cases: Vec<Case> = if args.only.is_empty() {
        cases
    } else {
        cases
            .into_iter()
            .filter(|c| args.only.iter().any(|n| n == &c.name))
            .collect()
    };
    if cases.is_empty() {
        return Err("没有要跑的用例".into());
    }
    let dir = args.cases.parent().unwrap_or(std::path::Path::new("."));
    let mut images = Vec::new();
    for case in &cases {
        let (w, h, bgra) = common::load_png(&dir.join(&case.image))?;
        images.push((w, h, bgra));
    }

    let mut languages = Vec::new();
    for tag in ["en-US", "zh-Hans-CN"] {
        eprintln!("language {tag}");
        let t = Instant::now();
        let lang = Language::CreateLanguage(&HSTRING::from(tag)).map_err(|e| e.to_string())?;
        let engine = OcrEngine::TryCreateFromLanguage(&lang).map_err(|e| format!("{tag}: {e}"))?;
        let load_ms = elapsed_ms(t);
        let mut rows = Vec::new();
        for (case, (w, h, bgra)) in cases.iter().zip(images.iter()) {
            rows.push(measure(
                &engine,
                case,
                *w,
                *h,
                bgra,
                args.runs,
                args.verbose,
            )?);
        }
        let (ws, private) = common::memory_mb()?;
        print_table(tag, load_ms, ws, private, &rows);
        languages.push(serde_json::json!({
            "language": tag,
            "load_ms": load_ms,
            "memory_mb": {"working_set": ws, "private": private},
            "hot_median_sum_ms": rows.iter().map(|r| r.hot_median).sum::<f64>(),
            "cer_mean": mean_cer(&rows),
            "cases": rows.iter().map(Row::json).collect::<Vec<_>>(),
        }));
    }
    if let Some(parent) = args.out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&serde_json::json!({
        "runs": args.runs,
        "languages": languages,
    }))
    .map_err(|e| e.to_string())?;
    std::fs::write(&args.out, text).map_err(|e| e.to_string())?;
    eprintln!("wrote {}", args.out.display());
    Ok(())
}

struct Row {
    name: String,
    width: u32,
    height: u32,
    cold_ms: f64,
    hot_median: f64,
    hot_min: f64,
    lines: usize,
    ref_lines: usize,
    cer: f64,
    text: Vec<String>,
}

impl Row {
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "width": self.width,
            "height": self.height,
            "cold_ms": self.cold_ms,
            "hot_median_ms": self.hot_median,
            "hot_min_ms": self.hot_min,
            "lines": self.lines,
            "ref_lines": self.ref_lines,
            "cer": self.cer,
            "text": self.text,
        })
    }
}

fn measure(
    engine: &OcrEngine,
    case: &Case,
    w: u32,
    h: u32,
    bgra: &[u8],
    runs: usize,
    verbose: bool,
) -> Result<Row, String> {
    eprint!("  {} ... ", case.name);
    let (cold_lines, cold_ms) = recognize(engine, w, h, bgra)?;
    let mut hots = Vec::with_capacity(runs);
    let mut last = cold_lines;
    for _ in 0..runs {
        let (lines, ms) = recognize(engine, w, h, bgra)?;
        hots.push(ms);
        last = lines;
    }
    let hot_median = common::median(&hots);
    let hot_min = common::minimum(&hots);
    let hyp: String = last.iter().map(String::as_str).collect();
    let refe: String = case.lines.iter().map(String::as_str).collect();
    let cer = ocr::cer(&refe, &hyp);
    eprintln!("cold {cold_ms:.1} ms, hot {hot_median:.1} ms, cer {cer:.4}");
    if verbose {
        for line in &last {
            println!("  {}  {line}", case.name);
        }
    }
    Ok(Row {
        name: case.name.clone(),
        width: w,
        height: h,
        cold_ms,
        hot_median,
        hot_min,
        lines: last.len(),
        ref_lines: case.lines.len(),
        cer,
        text: last,
    })
}

fn recognize(
    engine: &OcrEngine,
    w: u32,
    h: u32,
    bgra: &[u8],
) -> Result<(Vec<String>, f64), String> {
    let t = Instant::now();
    let buffer = CryptographicBuffer::CreateFromByteArray(bgra).map_err(|e| e.to_string())?;
    let bitmap =
        SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w as i32, h as i32)
            .map_err(|e| e.to_string())?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|e| e.to_string())?;
    let ms = elapsed_ms(t);
    let view = result.Lines().map_err(|e| e.to_string())?;
    let n = view.Size().map_err(|e| e.to_string())?;
    let mut lines = Vec::with_capacity(n as usize);
    for i in 0..n {
        lines.push(
            view.GetAt(i)
                .map_err(|e| e.to_string())?
                .Text()
                .map_err(|e| e.to_string())?
                .to_string(),
        );
    }
    Ok((lines, ms))
}

fn mean_cer(rows: &[Row]) -> f64 {
    if rows.is_empty() {
        0.0
    } else {
        rows.iter().map(|r| r.cer).sum::<f64>() / rows.len() as f64
    }
}

fn print_table(tag: &str, load_ms: f64, ws: f64, private: f64, rows: &[Row]) {
    println!("\n## {tag}");
    println!("| 用例 | 尺寸 | 冷 ms | 热中位 ms | 行数（识别/答案） | CER |");
    println!("|---|---|---:|---:|---:|---:|");
    for row in rows {
        println!(
            "| {} | {}x{} | {:.1} | {:.1} | {}/{} | {:.4} |",
            row.name,
            row.width,
            row.height,
            row.cold_ms,
            row.hot_median,
            row.lines,
            row.ref_lines,
            row.cer
        );
    }
    let sum: f64 = rows.iter().map(|r| r.hot_median).sum();
    println!(
        "\n加载 {load_ms:.1} ms；工作集 {ws:.1} MB，私有 {private:.1} MB；热中位数之和 {sum:.1} ms；CER 平均 {:.4}\n",
        mean_cer(rows)
    );
}

fn elapsed_ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        cases: PathBuf::from("crates/ocr/testdata/cases.json"),
        runs: 5,
        only: Vec::new(),
        verbose: false,
        out: PathBuf::from(".delegate/tmp/ocr-winocr.json"),
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--cases" => out.cases = PathBuf::from(need(&mut args, &flag)?),
            "--runs" => {
                out.runs = need(&mut args, &flag)?
                    .parse()
                    .map_err(|_| "无法解析 --runs".to_string())?
            }
            "--only" => {
                out.only = need(&mut args, &flag)?
                    .split(',')
                    .map(str::to_string)
                    .collect()
            }
            "--verbose" => out.verbose = true,
            "--out" => out.out = PathBuf::from(need(&mut args, &flag)?),
            other => return Err(format!("未知参数 {other}")),
        }
    }
    Ok(out)
}

fn need(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} 缺少取值"))
}
