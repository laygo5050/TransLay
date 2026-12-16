//! Bergamot 测速和质量对照。不带参数时用默认值跑全部语料。
//!
//! chrF 按 sacrebleu 默认：字符 n = 1..6，β = 2，先去掉两边所有空白，
//! 不用 epsilon 平滑（有效阶），分数是 0–100。平均分是每条分数的算术平均。
//!
//! 默认关掉本进程的节能调度（见 `disable_power_throttling`），`--eco` 保留系统默认。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use mt::{Library, Translator, fix_zh_punct};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation,
};

struct Args {
    dll: Option<PathBuf>,
    config: PathBuf,
    cases: PathBuf,
    google: PathBuf,
    workers: Vec<usize>,
    batch_words: Vec<usize>,
    alignment: Vec<String>,
    runs: usize,
    only: Vec<String>,
    verbose: bool,
    eco: bool,
    out: PathBuf,
    quality: PathBuf,
}

#[derive(Clone)]
struct Case {
    id: String,
    group: String,
    text: String,
    html: bool,
}

#[derive(Clone, Copy)]
struct Mem {
    private_mb: f64,
    working_set_mb: f64,
    peak_working_set_mb: f64,
}

struct Timed {
    segments: usize,
    cold_ms: f64,
    hot_median_ms: f64,
    hot_min_ms: f64,
}

struct Row {
    id: String,
    src: String,
    src_chars: usize,
    out_chars: usize,
    cold_ms: f64,
    hot_median_ms: f64,
    hot_min_ms: f64,
    raw: String,
    text: String,
    google: Option<String>,
    chrf: Option<f64>,
}

struct Combo {
    workers: usize,
    batch_words: usize,
    alignment: String,
    new_ms: f64,
    mem_new: Mem,
    first_ms: f64,
    mem_first: Mem,
    mem_end: Mem,
    mem_drop_private_mb: f64,
    mem_drop_working_set_mb: f64,
    diff_from_first: usize,
    chrf_mean: Option<f64>,
    rows: Vec<Row>,
    screen_doc: Option<Timed>,
    screen_ui: Option<Timed>,
    screen_long: Option<Timed>,
    error: Option<String>,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    check_chrf()?;
    let args = parse(std::env::args().skip(1))?;
    let all = load_cases(&args.cases)?;
    let doc1 = all
        .iter()
        .find(|c| c.id == "doc-1")
        .map(|c| c.text.clone())
        .ok_or("语料里没有 doc-1")?;
    let cases = select_cases(&all, &args.only)?;
    let google = load_google(&args.google)?;
    if args.eco {
        eprintln!("scheduling: system default (--eco)");
    } else {
        disable_power_throttling()?;
        eprintln!("scheduling: power throttling off");
    }

    let t = Instant::now();
    let lib = Library::load(args.dll.as_deref()).map_err(|e| e.to_string())?;
    let load_ms = elapsed_ms(t);
    let dll_bytes = std::fs::metadata(lib.path())
        .map_err(|e| e.to_string())?
        .len();
    eprintln!(
        "load {load_ms:.1} ms, {} bytes, {}",
        dll_bytes,
        lib.path().display()
    );

    let mut combos = Vec::new();
    let mut baseline: Option<HashMap<String, String>> = None;
    for &workers in &args.workers {
        for &batch_words in &args.batch_words {
            for alignment in &args.alignment {
                let combo = run_combo(
                    &Job {
                        lib: &lib,
                        args: &args,
                        cases: &cases,
                        doc1: &doc1,
                        google: google.as_ref(),
                        baseline: baseline.as_ref(),
                    },
                    workers,
                    batch_words,
                    alignment,
                )?;
                if combo.error.is_none() && baseline.is_none() {
                    baseline = Some(
                        combo
                            .rows
                            .iter()
                            .map(|r| (r.id.clone(), r.text.clone()))
                            .collect(),
                    );
                    write_quality(&args.quality, &combo)?;
                }
                print_combo(&combo);
                combos.push(combo);
                write_out(&args, load_ms, dll_bytes, lib.path(), &combos)?;
            }
        }
    }
    print_summary(&combos);
    eprintln!("wrote {}", args.out.display());
    eprintln!("wrote {}", args.quality.display());
    Ok(())
}

struct Job<'a> {
    lib: &'a std::sync::Arc<Library>,
    args: &'a Args,
    cases: &'a [Case],
    doc1: &'a str,
    google: Option<&'a HashMap<String, String>>,
    baseline: Option<&'a HashMap<String, String>>,
}

fn run_combo(
    job: &Job<'_>,
    workers: usize,
    batch_words: usize,
    alignment: &str,
) -> Result<Combo, String> {
    eprintln!("combo workers={workers} batch-words={batch_words} alignment={alignment}");
    let spec = overrides(batch_words, alignment);
    let skip_html = alignment == "off";
    let score = job.baseline.is_none();
    let t = Instant::now();
    let translator = match Translator::new(job.lib, &job.args.config, Some(&spec), workers) {
        Ok(translator) => translator,
        Err(e) => {
            let msg = e.to_string();
            eprintln!("  创建失败: {msg}");
            return Ok(failed_combo(workers, batch_words, alignment, msg));
        }
    };
    let new_ms = elapsed_ms(t);
    let mem_new = memory()?;

    let (first_ms, _) = time_translate(&translator, &[job.doc1], false)?;
    let mem_first = memory()?;
    eprintln!("  new {new_ms:.1} ms, first {first_ms:.1} ms");

    let mut rows = Vec::new();
    for case in job.cases {
        if skip_html && case.html {
            continue;
        }
        rows.push(measure_case(
            &translator,
            case,
            job.args.runs,
            job.google,
            score,
            job.args.verbose,
        )?);
    }

    let screen_doc = measure_screen(
        &translator,
        "screen-doc",
        &texts_of(job.cases, &["doc"]),
        job.args.runs,
    )?;
    let screen_ui = measure_screen(
        &translator,
        "screen-ui",
        &texts_of(job.cases, &["ui", "dialog"]),
        job.args.runs,
    )?;
    let long_parts = job
        .cases
        .iter()
        .find(|c| c.id == "long-1")
        .map(|c| split_sentences(&c.text))
        .unwrap_or_default();
    let long_refs: Vec<&str> = long_parts.iter().map(String::as_str).collect();
    let screen_long = measure_screen(&translator, "screen-long", &long_refs, job.args.runs)?;

    let mem_end = memory()?;
    drop(translator);
    let mem_drop = memory()?;

    let diff_from_first = job.baseline.map_or(0, |base| {
        rows.iter()
            .filter(|r| base.get(&r.id).is_some_and(|t| t != &r.text))
            .count()
    });
    let chrf_mean = if score {
        mean(rows.iter().filter_map(|r| r.chrf))
    } else {
        None
    };

    Ok(Combo {
        workers,
        batch_words,
        alignment: alignment.to_string(),
        new_ms,
        mem_new,
        first_ms,
        mem_first,
        mem_end,
        mem_drop_private_mb: mem_drop.private_mb,
        mem_drop_working_set_mb: mem_drop.working_set_mb,
        diff_from_first,
        chrf_mean,
        rows,
        screen_doc,
        screen_ui,
        screen_long,
        error: None,
    })
}

fn failed_combo(workers: usize, batch_words: usize, alignment: &str, error: String) -> Combo {
    let zero = Mem {
        private_mb: 0.0,
        working_set_mb: 0.0,
        peak_working_set_mb: 0.0,
    };
    Combo {
        workers,
        batch_words,
        alignment: alignment.to_string(),
        new_ms: 0.0,
        mem_new: zero,
        first_ms: 0.0,
        mem_first: zero,
        mem_end: zero,
        mem_drop_private_mb: 0.0,
        mem_drop_working_set_mb: 0.0,
        diff_from_first: 0,
        chrf_mean: None,
        rows: Vec::new(),
        screen_doc: None,
        screen_ui: None,
        screen_long: None,
        error: Some(error),
    }
}

fn measure_case(
    translator: &Translator,
    case: &Case,
    runs: usize,
    google: Option<&HashMap<String, String>>,
    score: bool,
    verbose: bool,
) -> Result<Row, String> {
    let (cold_ms, _) = time_translate(translator, &[&case.text], case.html)?;
    let mut samples = Vec::with_capacity(runs);
    let mut raw = String::new();
    for _ in 0..runs {
        let (ms, out) = time_translate(translator, &[&case.text], case.html)?;
        samples.push(ms);
        raw = out.into_iter().next().unwrap_or_default();
    }
    let text = fix_zh_punct(&raw);
    let google_text = google.and_then(|g| g.get(&case.id).cloned());
    let chrf = if score {
        google_text.as_ref().map(|g| chrf_score(&text, g))
    } else {
        None
    };
    eprintln!(
        "  {} cold {cold_ms:.1} ms, hot {:.1} ms",
        case.id,
        median(&samples)
    );
    if verbose {
        eprintln!("    src: {}", case.text);
        eprintln!("    mt:  {text}");
        eprintln!("    google: {}", google_text.as_deref().unwrap_or(""));
    }
    Ok(Row {
        id: case.id.clone(),
        src: case.text.clone(),
        src_chars: case.text.chars().count(),
        out_chars: text.chars().count(),
        cold_ms,
        hot_median_ms: median(&samples),
        hot_min_ms: minimum(&samples),
        raw,
        text,
        google: if score { google_text } else { None },
        chrf,
    })
}

fn measure_screen(
    translator: &Translator,
    name: &str,
    texts: &[&str],
    runs: usize,
) -> Result<Option<Timed>, String> {
    if texts.is_empty() {
        return Ok(None);
    }
    let (cold_ms, _) = time_translate(translator, texts, false)?;
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        let (ms, _) = time_translate(translator, texts, false)?;
        samples.push(ms);
    }
    let timed = Timed {
        segments: texts.len(),
        cold_ms,
        hot_median_ms: median(&samples),
        hot_min_ms: minimum(&samples),
    };
    eprintln!(
        "  {name} n={} cold {:.1} ms, hot {:.1} ms",
        timed.segments, timed.cold_ms, timed.hot_median_ms
    );
    Ok(Some(timed))
}

fn texts_of<'a>(cases: &'a [Case], groups: &[&str]) -> Vec<&'a str> {
    cases
        .iter()
        .filter(|c| groups.iter().any(|g| *g == c.group))
        .map(|c| c.text.as_str())
        .collect()
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if c == '.' {
            let piece = text[start..=i].trim();
            if !piece.is_empty() {
                out.push(piece.to_string());
            }
            start = i + c.len_utf8();
        }
    }
    let rest = text[start..].trim();
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    out
}

fn overrides(batch_words: usize, alignment: &str) -> String {
    let value = if alignment == "off" { "''" } else { "soft" };
    format!("mini-batch-words: {batch_words}\nalignment: {value}\n")
}

fn time_translate(
    translator: &Translator,
    texts: &[&str],
    html: bool,
) -> Result<(f64, Vec<String>), String> {
    let t = Instant::now();
    let out = translator
        .translate(texts, html)
        .map_err(|e| e.to_string())?;
    Ok((elapsed_ms(t), out))
}

fn print_combo(combo: &Combo) {
    println!(
        "\n## workers={} batch-words={} alignment={}",
        combo.workers, combo.batch_words, combo.alignment
    );
    if let Some(error) = &combo.error {
        println!("创建失败：{error}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        return;
    }
    println!("| id | 字符数 | 冷 ms | 热中位 ms | 热最小 ms |");
    println!("|---|---:|---:|---:|---:|");
    for row in &combo.rows {
        println!(
            "| {} | {} | {:.1} | {:.1} | {:.1} |",
            row.id, row.src_chars, row.cold_ms, row.hot_median_ms, row.hot_min_ms
        );
    }
    println!(
        "新建 {:.1} ms；首次翻译 {:.1} ms；内存 MB 新建后 私有 {:.1}/工作集 {:.1}，首次后 私有 {:.1}/工作集 {:.1}，结束 私有 {:.1}/工作集 {:.1}/峰值 {:.1}，释放后私有 {:.1}；整屏中位 doc {} / ui {} / long {} ms；译文不同 {} 条；平均 chrF {}",
        combo.new_ms,
        combo.first_ms,
        combo.mem_new.private_mb,
        combo.mem_new.working_set_mb,
        combo.mem_first.private_mb,
        combo.mem_first.working_set_mb,
        combo.mem_end.private_mb,
        combo.mem_end.working_set_mb,
        combo.mem_end.peak_working_set_mb,
        combo.mem_drop_private_mb,
        fmt_ms(combo.screen_doc.as_ref().map(|s| s.hot_median_ms)),
        fmt_ms(combo.screen_ui.as_ref().map(|s| s.hot_median_ms)),
        fmt_ms(combo.screen_long.as_ref().map(|s| s.hot_median_ms)),
        combo.diff_from_first,
        fmt_chrf(combo.chrf_mean),
    );
    let _ = std::io::Write::flush(&mut std::io::stdout());
}

fn print_summary(combos: &[Combo]) {
    let _ = std::io::Write::flush(&mut std::io::stdout());
    println!("\n## 汇总");
    println!(
        "| workers | batch-words | alignment | 首次翻译 ms | 热中位数之和 | screen-doc ms | screen-ui ms | screen-long ms | 峰值工作集 MB |"
    );
    println!("|---:|---:|---|---:|---:|---:|---:|---:|---:|");
    for combo in combos {
        if combo.error.is_some() {
            println!(
                "| {} | {} | {} | 失败 |  |  |  |  |  |",
                combo.workers, combo.batch_words, combo.alignment
            );
            continue;
        }
        let sum: f64 = combo.rows.iter().map(|r| r.hot_median_ms).sum();
        println!(
            "| {} | {} | {} | {:.1} | {:.1} | {} | {} | {} | {:.1} |",
            combo.workers,
            combo.batch_words,
            combo.alignment,
            combo.first_ms,
            sum,
            fmt_ms(combo.screen_doc.as_ref().map(|s| s.hot_median_ms)),
            fmt_ms(combo.screen_ui.as_ref().map(|s| s.hot_median_ms)),
            fmt_ms(combo.screen_long.as_ref().map(|s| s.hot_median_ms)),
            combo.mem_end.peak_working_set_mb,
        );
    }
    let _ = std::io::Write::flush(&mut std::io::stdout());
}

fn write_quality(path: &Path, combo: &Combo) -> Result<(), String> {
    ensure_parent(path)?;
    let mut text = String::from(
        "| id | 原文 | Bergamot（后处理前） | Bergamot（后处理后） | Google | chrF |\n|---|---|---|---|---|---:|\n",
    );
    for row in &combo.rows {
        text.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            cell(&row.id),
            cell(&row.src),
            cell(&row.raw),
            cell(&row.text),
            cell(row.google.as_deref().unwrap_or("")),
            fmt_chrf(row.chrf),
        ));
    }
    text.push_str(&format!("\n平均 chrF：{}\n", fmt_chrf(combo.chrf_mean)));
    std::fs::write(path, text).map_err(|e| e.to_string())
}

fn write_out(
    args: &Args,
    load_ms: f64,
    dll_bytes: u64,
    dll_path: &Path,
    combos: &[Combo],
) -> Result<(), String> {
    ensure_parent(&args.out)?;
    let body = serde_json::json!({
        "dll_path": dll_path.to_string_lossy(),
        "dll_bytes": dll_bytes,
        "load_ms": load_ms,
        "runs": args.runs,
        "power_throttling": if args.eco { "system default" } else { "off" },
        "chrf": {
            "n": "1..6",
            "beta": 2,
            "whitespace": "removed",
            "smoothing": "effective-order",
            "scale": "0-100",
            "average": "macro",
        },
        "combos": combos.iter().map(combo_json).collect::<Vec<_>>(),
    });
    let text = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
    std::fs::write(&args.out, text).map_err(|e| e.to_string())
}

fn combo_json(combo: &Combo) -> serde_json::Value {
    let hot_sum: f64 = combo.rows.iter().map(|r| r.hot_median_ms).sum();
    serde_json::json!({
        "workers": combo.workers,
        "batch_words": combo.batch_words,
        "alignment": combo.alignment,
        "error": combo.error,
        "new_ms": combo.new_ms,
        "first_ms": combo.first_ms,
        "memory_mb": {
            "after_new": mem_json(&combo.mem_new),
            "after_first": mem_json(&combo.mem_first),
            "end": mem_json(&combo.mem_end),
            "after_drop": {
                "private": combo.mem_drop_private_mb,
                "working_set": combo.mem_drop_working_set_mb,
            },
        },
        "diff_from_first": combo.diff_from_first,
        "chrf_mean": combo.chrf_mean,
        "hot_median_sum_ms": hot_sum,
        "cases": combo.rows.iter().map(row_json).collect::<Vec<_>>(),
        "screens": {
            "screen-doc": timed_json(combo.screen_doc.as_ref()),
            "screen-ui": timed_json(combo.screen_ui.as_ref()),
            "screen-long": timed_json(combo.screen_long.as_ref()),
        },
    })
}

fn mem_json(mem: &Mem) -> serde_json::Value {
    serde_json::json!({
        "private": mem.private_mb,
        "working_set": mem.working_set_mb,
        "peak_working_set": mem.peak_working_set_mb,
    })
}

fn row_json(row: &Row) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "src": row.src,
        "src_chars": row.src_chars,
        "out_chars": row.out_chars,
        "cold_ms": row.cold_ms,
        "hot_median_ms": row.hot_median_ms,
        "hot_min_ms": row.hot_min_ms,
        "raw": row.raw,
        "text": row.text,
        "google": row.google,
        "chrf": row.chrf,
    })
}

fn timed_json(timed: Option<&Timed>) -> serde_json::Value {
    timed.map_or(serde_json::Value::Null, |t| {
        serde_json::json!({
            "segments": t.segments,
            "cold_ms": t.cold_ms,
            "hot_median_ms": t.hot_median_ms,
            "hot_min_ms": t.hot_min_ms,
        })
    })
}

fn load_cases(path: &Path) -> Result<Vec<Case>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let items = value.as_array().ok_or("语料不是数组")?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(Case {
            id: item["id"].as_str().unwrap_or("").to_string(),
            group: item["group"].as_str().unwrap_or("").to_string(),
            text: item["text"].as_str().unwrap_or("").to_string(),
            html: item["html"].as_bool().unwrap_or(false),
        });
    }
    Ok(out)
}

fn select_cases(all: &[Case], only: &[String]) -> Result<Vec<Case>, String> {
    if only.is_empty() {
        return Ok(all.to_vec());
    }
    let cases: Vec<Case> = all
        .iter()
        .filter(|c| only.iter().any(|id| id == &c.id))
        .cloned()
        .collect();
    if cases.is_empty() {
        return Err("没有要跑的条目".into());
    }
    Ok(cases)
}

fn load_google(path: &Path) -> Result<Option<HashMap<String, String>>, String> {
    if !path.is_file() {
        eprintln!("没有 {}，跳过 Google 对照", path.display());
        return Ok(None);
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let obj = value.as_object().ok_or("Google 译文不是对象")?;
    let mut map = HashMap::new();
    for (k, v) in obj {
        map.insert(k.clone(), v.as_str().unwrap_or("").to_string());
    }
    Ok(Some(map))
}

fn memory() -> Result<Mem, String> {
    let mut info = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..PROCESS_MEMORY_COUNTERS_EX::default()
    };
    unsafe {
        // SAFETY: info.cb 是结构体大小，当前进程句柄由 GetCurrentProcess 给出。
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut info as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            info.cb,
        )
        .map_err(|e| e.to_string())?;
    }
    let mb = 1024.0 * 1024.0;
    Ok(Mem {
        private_mb: info.PrivateUsage as f64 / mb,
        working_set_mb: info.WorkingSetSize as f64 / mb,
        peak_working_set_mb: info.PeakWorkingSetSize as f64 / mb,
    })
}

/// 关掉本进程的节能调度（EcoQoS）。没有前台窗口的控制台进程在大小核 CPU 上常被放到小核，
/// i5-13400 上翻译慢约 2.5 倍。TransLay 翻译时遮罩在前台，这里模拟那种情况。
fn disable_power_throttling() -> Result<(), String> {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        // SAFETY: state 是合法的 PROCESS_POWER_THROTTLING_STATE，大小如实传入。
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .map_err(|e| format!("SetProcessInformation: {e}"))
}

fn ensure_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

fn minimum(values: &[f64]) -> f64 {
    values.iter().copied().reduce(f64::min).unwrap_or(0.0)
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let values: Vec<f64> = values.collect();
    if values.is_empty() {
        None
    } else {
        Some(values.iter().sum::<f64>() / values.len() as f64)
    }
}

fn fmt_ms(value: Option<f64>) -> String {
    value.map_or_else(|| "无".to_string(), |v| format!("{v:.1}"))
}

fn fmt_chrf(value: Option<f64>) -> String {
    value.map_or_else(|| "无".to_string(), |v| format!("{v:.2}"))
}

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\r', "").replace('\n', " ")
}

/// sacrebleu chrF（n = 1..6，β = 2，去掉全部空白，有效阶，0–100）。
fn chrf_score(hypothesis: &str, reference: &str) -> f64 {
    let hyp = strip_ws(hypothesis);
    let refer = strip_ws(reference);
    let factor = 4.0;
    let mut avg_p = 0.0;
    let mut avg_r = 0.0;
    let mut effective = 0;
    for n in 1..=6 {
        let (nh, nr, nm) = ngram_match(&hyp, &refer, n);
        if nh > 0 && nr > 0 {
            avg_p += nm as f64 / nh as f64;
            avg_r += nm as f64 / nr as f64;
            effective += 1;
        }
    }
    if effective == 0 {
        return 0.0;
    }
    avg_p /= effective as f64;
    avg_r /= effective as f64;
    if avg_p + avg_r == 0.0 {
        return 0.0;
    }
    100.0 * (1.0 + factor) * avg_p * avg_r / (factor * avg_p + avg_r)
}

fn strip_ws(s: &str) -> Vec<char> {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn ngram_match(hyp: &[char], refer: &[char], n: usize) -> (usize, usize, usize) {
    let rc = ngram_counts(refer, n);
    if rc.is_empty() {
        return (0, 0, 0);
    }
    let hc = ngram_counts(hyp, n);
    let nh: usize = hc.values().sum();
    let nr: usize = rc.values().sum();
    let mut nm = 0;
    for (gram, count) in &hc {
        if let Some(r) = rc.get(gram) {
            nm += (*count).min(*r);
        }
    }
    (nh, nr, nm)
}

fn ngram_counts(chars: &[char], n: usize) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    if chars.len() < n {
        return counts;
    }
    for i in 0..=chars.len() - n {
        let gram: String = chars[i..i + n].iter().collect();
        *counts.entry(gram).or_insert(0) += 1;
    }
    counts
}

fn check_chrf() -> Result<(), String> {
    let same = chrf_score("你好", "你好");
    if (same - 100.0).abs() > 1e-6 {
        return Err(format!("chrF 自检失败: 相同字符串得分 {same}"));
    }
    if chrf_score("", "") != 0.0 {
        return Err("chrF 自检失败: 空串得分不是 0".into());
    }
    let partial = chrf_score("ab", "ac");
    if (partial - 25.0).abs() > 1e-6 {
        return Err(format!("chrF 自检失败: ab/ac 得分 {partial}"));
    }
    Ok(())
}

fn parse(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut dll = None;
    let mut config = PathBuf::from("models/bergamot/enzh/config.yml");
    let mut cases = PathBuf::from("crates/mt/testdata/en.json");
    let mut google = PathBuf::from("crates/mt/testdata/google-zh.json");
    let mut workers = vec![1];
    let mut batch_words = vec![1024];
    let mut alignment = vec!["soft".to_string()];
    let mut runs = 5;
    let mut only = Vec::new();
    let mut verbose = false;
    let mut eco = false;
    let mut out = PathBuf::from(".delegate/tmp/mt-bench.json");
    let mut quality = PathBuf::from(".delegate/tmp/mt-quality.md");

    let mut it = args;
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--verbose" => verbose = true,
            "--eco" => eco = true,
            "--dll" => dll = Some(PathBuf::from(take(&mut it, "--dll")?)),
            "--config" => config = PathBuf::from(take(&mut it, "--config")?),
            "--cases" => cases = PathBuf::from(take(&mut it, "--cases")?),
            "--google" => google = PathBuf::from(take(&mut it, "--google")?),
            "--workers" => workers = parse_usize_list(&take(&mut it, "--workers")?, "workers")?,
            "--batch-words" => {
                batch_words = parse_usize_list(&take(&mut it, "--batch-words")?, "batch-words")?;
            }
            "--alignment" => alignment = parse_alignment(&take(&mut it, "--alignment")?)?,
            "--runs" => {
                runs = take(&mut it, "--runs")?
                    .parse()
                    .map_err(|_| "runs 不是整数")?;
                if runs == 0 {
                    return Err("runs 至少为 1".into());
                }
            }
            "--only" => {
                only = take(&mut it, "--only")?
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "--out" => out = PathBuf::from(take(&mut it, "--out")?),
            "--quality" => quality = PathBuf::from(take(&mut it, "--quality")?),
            other => return Err(format!("未知参数 {other}")),
        }
    }
    Ok(Args {
        dll,
        config,
        cases,
        google,
        workers,
        batch_words,
        alignment,
        runs,
        only,
        verbose,
        eco,
        out,
        quality,
    })
}

fn take(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} 缺少参数"))
}

fn parse_usize_list(s: &str, name: &str) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    for part in s.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("{name} 含有空项"));
        }
        let n: usize = part
            .parse()
            .map_err(|_| format!("{name} 里的 {part} 不是整数"))?;
        if n == 0 {
            return Err(format!("{name} 必须 ≥ 1"));
        }
        out.push(n);
    }
    if out.is_empty() {
        return Err(format!("{name} 为空"));
    }
    Ok(out)
}

fn parse_alignment(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for part in s.split(',') {
        let part = part.trim();
        if part != "soft" && part != "off" {
            return Err(format!("alignment 只能是 soft 或 off，收到 {part}"));
        }
        out.push(part.to_string());
    }
    if out.is_empty() {
        return Err("alignment 为空".into());
    }
    Ok(out)
}
