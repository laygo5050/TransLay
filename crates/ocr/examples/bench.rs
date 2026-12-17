//! PP-OCRv5 测速。不带参数时用默认值跑全部用例。

#[path = "common/mod.rs"]
mod common;

use std::path::PathBuf;

use common::Case;
use ocr::{Backend, Engine, Image, Line, Options, Timing};

struct Args {
    models: PathBuf,
    cases: PathBuf,
    backends: Vec<Backend>,
    threads: Vec<usize>,
    det_max: Vec<u32>,
    spins: Vec<bool>,
    rec_batch: usize,
    rec_min_width: u32,
    arena: bool,
    mem_pattern: bool,
    runs: usize,
    only: Vec<String>,
    line_mode: bool,
    verbose: bool,
    out: PathBuf,
}

struct Stage {
    det_pre: f64,
    det_run: f64,
    det_post: f64,
    rec_pre: f64,
    rec_run: f64,
    total: f64,
}

impl Stage {
    fn from(t: &Timing) -> Self {
        Self {
            det_pre: t.det_pre,
            det_run: t.det_run,
            det_post: t.det_post,
            rec_pre: t.rec_pre,
            rec_run: t.rec_run,
            total: t.total,
        }
    }

    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "total": self.total,
            "det_pre": self.det_pre,
            "det_run": self.det_run,
            "det_post": self.det_post,
            "rec_pre": self.rec_pre,
            "rec_run": self.rec_run,
        })
    }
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
    let mut images = Vec::new();
    let dir = args.cases.parent().unwrap_or(std::path::Path::new("."));
    for case in &cases {
        let path = dir.join(&case.image);
        let (w, h, bgra) = common::load_png(&path)?;
        if w != case.width || h != case.height {
            eprintln!(
                "{} 图片实际 {}x{}，cases.json 写的是 {}x{}",
                case.name, w, h, case.width, case.height
            );
        }
        images.push((w, h, bgra));
    }

    let mut combos = Vec::new();
    for backend in &args.backends {
        for &threads in &args.threads {
            for &det_max in &args.det_max {
                for &spin in &args.spins {
                    let opts = Options {
                        backend: *backend,
                        threads,
                        spin,
                        det_max_side: det_max,
                        rec_batch: args.rec_batch,
                        rec_min_width: args.rec_min_width,
                        arena: args.arena,
                        mem_pattern: args.mem_pattern,
                        ..Options::default()
                    };
                    eprintln!(
                        "combo {} threads={threads} det_max={det_max} spin={}",
                        backend_name(*backend),
                        if spin { "on" } else { "off" }
                    );
                    let mut engine = Engine::new(&args.models, &opts).map_err(|e| e.to_string())?;
                    let (det_load, rec_load) = engine.load_ms();
                    let mut rows = Vec::new();
                    for (case, (w, h, bgra)) in cases.iter().zip(images.iter()) {
                        let img = Image {
                            width: *w,
                            height: *h,
                            stride: *w as usize * 4,
                            bgra,
                        };
                        rows.push(measure(
                            &mut engine,
                            &img,
                            &opts,
                            case,
                            args.runs,
                            false,
                            args.verbose,
                        )?);
                        if args.line_mode && case.single {
                            rows.push(measure(
                                &mut engine,
                                &img,
                                &opts,
                                case,
                                args.runs,
                                true,
                                args.verbose,
                            )?);
                        }
                    }
                    let (ws, private) = common::memory_mb()?;
                    print_table(
                        &Combo {
                            backend: *backend,
                            threads,
                            det_max,
                            spin,
                            det_load,
                            rec_load,
                            working_set: ws,
                            private_mb: private,
                        },
                        &rows,
                    );
                    combos.push(serde_json::json!({
                        "backend": backend_name(*backend),
                        "threads": threads,
                        "det_max": det_max,
                        "spin": spin,
                        "load_ms": {"det": det_load, "rec": rec_load},
                        "memory_mb": {"working_set": ws, "private": private},
                        "hot_median_sum_ms": rows.iter().map(|r| r.hot_median.total).sum::<f64>(),
                        "cer_mean": mean_cer(&rows),
                        "cases": rows.iter().map(Row::json).collect::<Vec<_>>(),
                    }));
                    drop(engine);
                }
            }
        }
    }
    if let Some(parent) = args.out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&serde_json::json!({
        "runs": args.runs,
        "combos": combos,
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
    mode: &'static str,
    cold: Stage,
    hot_median: Stage,
    hot_min: Stage,
    lines: usize,
    ref_lines: usize,
    cer: f64,
    hypothesis: Vec<String>,
}

impl Row {
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "mode": self.mode,
            "width": self.width,
            "height": self.height,
            "cold_ms": self.cold.json(),
            "hot_median": self.hot_median.json(),
            "hot_min": self.hot_min.json(),
            "lines": self.lines,
            "ref_lines": self.ref_lines,
            "cer": self.cer,
            "text": self.hypothesis,
        })
    }
}

fn measure(
    engine: &mut Engine,
    img: &Image<'_>,
    opts: &Options,
    case: &Case,
    runs: usize,
    line_mode: bool,
    verbose: bool,
) -> Result<Row, String> {
    let label = if line_mode {
        format!("{} [line]", case.name)
    } else {
        case.name.clone()
    };
    eprint!("  {label} ... ");
    let (cold_lines, cold_t) = call(engine, img, opts, line_mode)?;
    let mut hots = Vec::with_capacity(runs);
    let mut last = cold_lines;
    for _ in 0..runs {
        let (lines, timing) = call(engine, img, opts, line_mode)?;
        hots.push(Stage::from(&timing));
        last = lines;
    }
    let hot_median = median_stage(&hots);
    let hot_min = min_stage(&hots);
    let cer = text_cer(&case.lines, &last);
    eprintln!(
        "cold {:.1} ms, hot {:.1} ms, cer {:.4}",
        cold_t.total, hot_median.total, cer
    );
    if verbose {
        for line in &last {
            println!(
                "  {label}  {:.3} ({},{})-({},{}) {}",
                line.score, line.rect[0], line.rect[1], line.rect[2], line.rect[3], line.text
            );
        }
    }
    Ok(Row {
        name: label,
        width: img.width,
        height: img.height,
        mode: if line_mode { "line" } else { "detect" },
        cold: Stage::from(&cold_t),
        hot_median,
        hot_min,
        lines: last.len(),
        ref_lines: case.lines.len(),
        cer,
        hypothesis: last.into_iter().map(|l| l.text).collect(),
    })
}

fn call(
    engine: &mut Engine,
    img: &Image<'_>,
    opts: &Options,
    line_mode: bool,
) -> Result<(Vec<Line>, Timing), String> {
    if line_mode {
        engine.recognize_line(img, opts).map_err(|e| e.to_string())
    } else {
        engine.recognize(img, opts).map_err(|e| e.to_string())
    }
}

fn text_cer(reference: &[String], lines: &[Line]) -> f64 {
    let hyp: String = lines.iter().map(|l| l.text.as_str()).collect();
    let refe: String = reference.iter().map(String::as_str).collect();
    ocr::cer(&refe, &hyp)
}

fn median_stage(xs: &[Stage]) -> Stage {
    Stage {
        det_pre: common::median(&xs.iter().map(|s| s.det_pre).collect::<Vec<_>>()),
        det_run: common::median(&xs.iter().map(|s| s.det_run).collect::<Vec<_>>()),
        det_post: common::median(&xs.iter().map(|s| s.det_post).collect::<Vec<_>>()),
        rec_pre: common::median(&xs.iter().map(|s| s.rec_pre).collect::<Vec<_>>()),
        rec_run: common::median(&xs.iter().map(|s| s.rec_run).collect::<Vec<_>>()),
        total: common::median(&xs.iter().map(|s| s.total).collect::<Vec<_>>()),
    }
}

fn min_stage(xs: &[Stage]) -> Stage {
    Stage {
        det_pre: common::minimum(&xs.iter().map(|s| s.det_pre).collect::<Vec<_>>()),
        det_run: common::minimum(&xs.iter().map(|s| s.det_run).collect::<Vec<_>>()),
        det_post: common::minimum(&xs.iter().map(|s| s.det_post).collect::<Vec<_>>()),
        rec_pre: common::minimum(&xs.iter().map(|s| s.rec_pre).collect::<Vec<_>>()),
        rec_run: common::minimum(&xs.iter().map(|s| s.rec_run).collect::<Vec<_>>()),
        total: common::minimum(&xs.iter().map(|s| s.total).collect::<Vec<_>>()),
    }
}

fn mean_cer(rows: &[Row]) -> f64 {
    if rows.is_empty() {
        0.0
    } else {
        rows.iter().map(|r| r.cer).sum::<f64>() / rows.len() as f64
    }
}

struct Combo {
    backend: Backend,
    threads: usize,
    det_max: u32,
    spin: bool,
    det_load: f64,
    rec_load: f64,
    working_set: f64,
    private_mb: f64,
}

fn print_table(combo: &Combo, rows: &[Row]) {
    println!(
        "\n## {} threads={} det_max={} spin={}",
        backend_name(combo.backend),
        combo.threads,
        combo.det_max,
        if combo.spin { "on" } else { "off" }
    );
    println!(
        "| 用例 | 尺寸 | 冷 ms | 热中位 ms（检测前处理/检测/检测后处理/识别前处理/识别） | 行数（识别/答案） | CER |"
    );
    println!("|---|---|---:|---|---:|---:|");
    for row in rows {
        let m = &row.hot_median;
        println!(
            "| {} | {}x{} | {:.1} | {:.1} ({:.1}/{:.1}/{:.1}/{:.1}/{:.1}) | {}/{} | {:.4} |",
            row.name,
            row.width,
            row.height,
            row.cold.total,
            m.total,
            m.det_pre,
            m.det_run,
            m.det_post,
            m.rec_pre,
            m.rec_run,
            row.lines,
            row.ref_lines,
            row.cer
        );
    }
    let sum: f64 = rows.iter().map(|r| r.hot_median.total).sum();
    println!(
        "\n加载 det {:.1} ms，rec {:.1} ms；工作集 {:.1} MB，私有 {:.1} MB；热中位数之和 {sum:.1} ms；CER 平均 {:.4}\n",
        combo.det_load,
        combo.rec_load,
        combo.working_set,
        combo.private_mb,
        mean_cer(rows)
    );
}

fn backend_name(backend: Backend) -> &'static str {
    match backend {
        Backend::Cpu => "cpu",
        #[cfg(feature = "directml")]
        Backend::DirectMl => "dml",
    }
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        models: PathBuf::from("models/ppocrv5"),
        cases: PathBuf::from("crates/ocr/testdata/cases.json"),
        backends: vec![Backend::Cpu],
        threads: vec![Options::default().threads],
        det_max: vec![960],
        spins: vec![false],
        rec_batch: Options::default().rec_batch,
        rec_min_width: Options::default().rec_min_width,
        arena: true,
        mem_pattern: Options::default().mem_pattern,
        runs: 5,
        only: Vec::new(),
        line_mode: false,
        verbose: false,
        out: PathBuf::from(".delegate/tmp/ocr-bench.json"),
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--models" => out.models = PathBuf::from(need(&mut args, &flag)?),
            "--cases" => out.cases = PathBuf::from(need(&mut args, &flag)?),
            "--backend" => out.backends = parse_backends(&need(&mut args, &flag)?)?,
            "--threads" => out.threads = parse_list(&need(&mut args, &flag)?)?,
            "--det-max" => out.det_max = parse_list(&need(&mut args, &flag)?)?,
            "--spin" => out.spins = parse_spins(&need(&mut args, &flag)?)?,
            "--runs" => out.runs = parse_one(&need(&mut args, &flag)?)?,
            "--rec-batch" => out.rec_batch = parse_one(&need(&mut args, &flag)?)?,
            "--rec-min-width" => out.rec_min_width = parse_one(&need(&mut args, &flag)?)?,
            "--only" => {
                out.only = need(&mut args, &flag)?
                    .split(',')
                    .map(str::to_string)
                    .collect();
            }
            "--line-mode" => out.line_mode = true,
            "--no-arena" => out.arena = false,
            "--no-mem-pattern" => out.mem_pattern = false,
            "--verbose" => out.verbose = true,
            "--out" => out.out = PathBuf::from(need(&mut args, &flag)?),
            other => return Err(format!("未知参数 {other}")),
        }
    }
    if out.backends.is_empty()
        || out.threads.is_empty()
        || out.det_max.is_empty()
        || out.spins.is_empty()
    {
        return Err("backend、threads、det-max、spin 不能是空列表".into());
    }
    Ok(out)
}

fn need(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} 缺少取值"))
}

fn parse_one<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("无法解析 {s}"))
}

fn parse_list<T: std::str::FromStr>(s: &str) -> Result<Vec<T>, String> {
    s.split(',').map(parse_one).collect()
}

fn parse_backends(s: &str) -> Result<Vec<Backend>, String> {
    s.split(',')
        .map(|p| match p {
            "cpu" => Ok(Backend::Cpu),
            #[cfg(feature = "directml")]
            "dml" => Ok(Backend::DirectMl),
            #[cfg(not(feature = "directml"))]
            "dml" => Err("未启用 directml feature".into()),
            other => Err(format!("未知后端 {other}")),
        })
        .collect()
}

fn parse_spins(s: &str) -> Result<Vec<bool>, String> {
    s.split(',')
        .map(|p| match p {
            "on" => Ok(true),
            "off" => Ok(false),
            other => Err(format!("spin 只能是 on 或 off，实际 {other}")),
        })
        .collect()
}
