//! 例子和集成测试共用：读用例、读 PNG、取进程内存。

use std::path::Path;

use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::GetCurrentProcess;

#[allow(dead_code)]
pub struct Case {
    pub name: String,
    pub image: String,
    pub width: u32,
    pub height: u32,
    pub single: bool,
    pub lines: Vec<String>,
}

pub fn load_cases(path: &Path) -> Result<Vec<Case>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let items = value.as_array().ok_or("cases.json 不是数组")?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let lines = item["lines"]
            .as_array()
            .ok_or("用例缺少 lines")?
            .iter()
            .map(|v| v.as_str().unwrap_or("").to_string())
            .collect();
        out.push(Case {
            name: item["name"].as_str().unwrap_or("").to_string(),
            image: item["image"].as_str().unwrap_or("").to_string(),
            width: item["width"].as_u64().unwrap_or(0) as u32,
            height: item["height"].as_u64().unwrap_or(0) as u32,
            single: item["single"].as_bool().unwrap_or(false),
            lines,
        });
    }
    Ok(out)
}

pub fn load_png(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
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

/// 工作集和私有内存，单位 MB。
#[allow(dead_code)]
pub fn memory_mb() -> Result<(f64, f64), String> {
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
    Ok((
        info.WorkingSetSize as f64 / mb,
        info.PrivateUsage as f64 / mb,
    ))
}

#[allow(dead_code)]
pub fn median(values: &[f64]) -> f64 {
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

#[allow(dead_code)]
pub fn minimum(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().copied().fold(f64::INFINITY, f64::min)
    }
}
