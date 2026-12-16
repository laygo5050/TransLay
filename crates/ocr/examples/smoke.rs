//! 冒烟测试：加载检测和识别模型，打印输入输出形状，用全零输入各推理一次。
//! 用法：cargo run -p ocr --example smoke --release -- <models 目录>

use std::time::Instant;

use ndarray::Array4;
use ort::session::Session;
use ort::value::TensorRef;

fn main() -> ort::Result<()> {
    let env = ort::init().with_name("ocr-smoke").build()?;
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "models/ppocrv5".into());
    for (name, shape) in [
        ("det.onnx", [1, 3, 640, 640]),
        ("rec.onnx", [1, 3, 48, 320]),
    ] {
        let t = Instant::now();
        let mut s = Session::builder(&env)?
            .with_intra_threads(4)?
            .commit_from_file(format!("{dir}/{name}"))?;
        let load = t.elapsed();
        for i in s.inputs() {
            println!("{name} input  {} {:?}", i.name(), i.dtype());
        }
        for o in s.outputs() {
            println!("{name} output {} {:?}", o.name(), o.dtype());
        }
        let x = Array4::<f32>::zeros(shape);
        let mut ms = Vec::new();
        for _ in 0..5 {
            let t = Instant::now();
            let out = s.run(ort::inputs![TensorRef::from_array_view(&x)?])?;
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            let (shape, _) = out[0].try_extract_tensor::<f32>()?;
            if ms.len() == 1 {
                println!("{name} output shape {shape:?}");
            }
        }
        println!(
            "{name} load {:.1}ms, runs {ms:.1?} ms",
            load.as_secs_f64() * 1000.0
        );
    }
    Ok(())
}
