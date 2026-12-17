#[path = "../examples/common/mod.rs"]
mod common;

use std::path::PathBuf;

use ocr::{Engine, Image, Options, cer};

/// 用默认参数跑全部测试图，每张 CER ≤ 2%。
/// fullscreen-ui-1x 不算：左边栏和代码两栏的阅读顺序本来就有歧义，CER 主要来自顺序不同。
#[test]
fn testdata_cer() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let models = root.join("../../models/ppocrv5");
    if !models.join("det.onnx").is_file() {
        println!("models/ppocrv5 不存在，跳过集成测试");
        return;
    }
    let cases = common::load_cases(&root.join("testdata/cases.json")).expect("读 cases.json");
    let opts = Options::default();
    let mut engine = Engine::new(&models, &opts).expect("加载模型");
    let mut failed = Vec::new();
    for case in cases.iter().filter(|c| c.name != "fullscreen-ui-1x") {
        let (w, h, bgra) =
            common::load_png(&root.join("testdata").join(&case.image)).expect("读图");
        let img = Image {
            width: w,
            height: h,
            stride: w as usize * 4,
            bgra: &bgra,
        };
        let (lines, _) = engine.recognize(&img, &opts).expect(&case.name);
        let hyp: String = lines.iter().map(|l| l.text.as_str()).collect();
        let score = cer(&case.lines.concat(), &hyp);
        println!("{} CER {score:.4}", case.name);
        if score > 0.02 {
            failed.push(format!("{} CER {score:.4}\nhyp: {hyp}", case.name));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn detect_then_recognize_rects_matches_recognize() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let models = root.join("../../models/ppocrv5");
    if !models.join("det.onnx").is_file() {
        println!("models/ppocrv5 不存在，跳过集成测试");
        return;
    }
    let cases = common::load_cases(&root.join("testdata/cases.json")).expect("读 cases.json");
    let case = cases
        .iter()
        .find(|c| c.name == "ui-small")
        .expect("ui-small");
    let (w, h, bgra) = common::load_png(&root.join("testdata").join(&case.image)).expect("读图");
    let img = Image {
        width: w,
        height: h,
        stride: w as usize * 4,
        bgra: &bgra,
    };
    let opts = Options::default();
    let mut engine = Engine::new(&models, &opts).expect("加载模型");
    let (full, _) = engine.recognize(&img, &opts).expect("recognize");
    let (rects, _) = engine.detect(&img, &opts).expect("detect");
    let (split, _) = engine
        .recognize_rects(&img, &rects, &opts)
        .expect("recognize_rects");
    assert_eq!(split.len(), full.len());
    for (a, b) in split.iter().zip(full.iter()) {
        assert_eq!(a.text, b.text);
        assert_eq!(a.rect, b.rect);
    }
}
