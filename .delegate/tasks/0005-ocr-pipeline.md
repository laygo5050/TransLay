# 0005 PP-OCRv5 识别流程和测速程序

## 背景

TransLay 要在本机做文字识别（OCR）：PP-OCRv5 mobile 的检测模型和识别模型，用 ONNX Runtime 在 CPU 上跑。这一步先把识别流程写成独立的库 `crates/ocr`，再写两个测速程序，量出速度和准确率，用来定参数。**这一步不接入 `crates/translay`**，那边的文件一个都不要改。

已经准备好的东西（Claude 做的，已暂存）：

- `crates/ocr/Cargo.toml`：依赖 `ort = "=2.0.0-rc.15"`（features = directml，构建时自动下载静态链接的 ONNX Runtime 1.31，已经下载过，在缓存里）和 `ndarray = "0.17"`。
- `crates/ocr/examples/smoke.rs`：能跑通的最小例子，演示 rc.15 的接口写法：先 `ort::init().build()` 得到 `Environment`，再 `Session::builder(&env)`。**接口以 `~/.cargo/registry/src/index.crates.io-*/ort-2.0.0-rc.15/` 里的源码为准，不要凭记忆写旧版本的接口。**
- `models/ppocrv5/`（不进版本库）：`det.onnx`（检测）、`rec.onnx`（识别）、`dict.txt`（识别字典，18383 行，每行一个字符，UTF-8）。
- `crates/ocr/testdata/`：10 张测试图（`images/*.png`，RGB，8 位）和标准答案 `cases.json`。每个用例有 `name`、`image`（相对 testdata 的路径）、`width`、`height`、`scale`、`single`（是否只有一行字）、`lines`（标准答案，按阅读顺序，同一行里的几段用空格连接）。**这些文件不要改。**

模型的输入输出（已实测）：

| | 输入 `x` | 输出 `fetch_name_0` |
|---|---|---|
| det.onnx | f32 `[N, 3, H, W]`，H、W 是 32 的倍数 | f32 `[N, 1, H, W]`，每个像素是文字的概率 |
| rec.onnx | f32 `[N, 3, 48, W]` | f32 `[N, T, 18385]`，T 约为 W/8 |

识别输出的 18385 类：下标 0 是 CTC 空白，1..=18383 对应 `dict.txt` 第 1..18383 行，18384 是空格。

## 要做的事

### 1. 库 `crates/ocr/src/`

可以拆成 `lib.rs`、`det.rs`、`rec.rs`、`resize.rs`、`eval.rs` 等，接口如下（名字照抄，方便后面接入）：

```rust
/// 一张 BGRA8 图片（和截屏得到的格式一样），每行 stride 字节
pub struct Image<'a> { pub width: u32, pub height: u32, pub stride: usize, pub bgra: &'a [u8] }

pub enum Backend { Cpu, DirectMl }

pub struct Options {
    pub backend: Backend,     // 默认 Cpu
    pub threads: usize,       // 推理线程数（intra-op），默认 4
    pub spin: bool,           // 线程池空闲时是否自旋等待，默认 false
    pub det_max_side: u32,    // 检测输入最长边上限，0 表示不缩小（但不超过 4000），默认 960
    pub bin_thresh: f32,      // 默认 0.3
    pub box_thresh: f32,      // 默认 0.6
    pub unclip_ratio: f32,    // 默认 1.5
    pub rec_batch: usize,     // 识别一批几行，默认 6
    pub score_thresh: f32,    // 识别平均置信度低于它的行丢掉，默认 0.5
}

pub struct Line { pub text: String, pub score: f32, pub rect: [i32; 4] } // x0, y0, x1, y1，原图像素，x1/y1 不含

#[derive(Default)]
pub struct Timing { pub det_pre: f64, pub det_run: f64, pub det_post: f64, pub rec_pre: f64, pub rec_run: f64, pub total: f64 } // 毫秒

pub struct Engine { /* Environment、两个 Session、字典 */ }
impl Engine {
    pub fn new(models_dir: &Path, opts: &Options) -> Result<Engine>;
    /// 检测 + 识别，结果按阅读顺序
    pub fn recognize(&mut self, img: &Image, opts: &Options) -> Result<(Vec<Line>, Timing)>;
    /// 跳过检测，把整张图当成一行直接识别
    pub fn recognize_line(&mut self, img: &Image, opts: &Options) -> Result<(Vec<Line>, Timing)>;
    /// 两个模型各自的加载耗时（毫秒），new 里记下来
    pub fn load_ms(&self) -> (f64, f64);
}
```

`Result` 用自己定义的简单错误类型（包一层字符串即可），能从 `ort::Error`、`std::io::Error` 转换。不要为此加新依赖。

**会话设置**：`with_intra_threads(threads)`，`with_inter_threads(1)`，优化级别用最高一级；`spin == false` 时把 `session.intra_op.allow_spinning` 和 `session.inter_op.allow_spinning` 设成 `"0"`（`impl_config_keys.rs` 里有现成的方法）。DirectML 后端按 ort 文档的要求关掉 memory pattern、用顺序执行，执行器在 `src/ep/directml.rs`。

**检测前处理**：
- 缩放比例 s：最长边超过 `det_max_side`（为 0 时按 4000 算）就 s = 上限 / 最长边，否则 s = 1。不放大。
- s < 1 时用**面积平均**缩小到 (round(w·s), round(h·s))；s = 1 时不做任何重采样。
- 然后在右边和下边补到 32 的倍数（至少 32），补的像素**复制边缘像素**。不要像 PaddleOCR 那样把图拉伸到 32 的倍数。
- 通道顺序就是 BGRA 里的 B、G、R（模型训练时用的就是 BGR），转成 CHW：`(v / 255 − mean[c]) / std[c]`，mean = [0.485, 0.456, 0.406]，std = [0.229, 0.224, 0.225]，c = 0 是 B。

**检测后处理**（PaddleOCR 的 DBPostProcess，屏幕文字都是横平竖直的，所以用轴对齐矩形，不需要 OpenCV）：
1. 只看有效区域（不含补的边）：概率 > `bin_thresh` 的像素为 1。
2. 8 连通求连通块（两遍扫描加并查集，或者用显式栈的洪水填充，不要递归），最多取 1000 个。
3. 每块取外接矩形，宽 w、高 h（像素数）。min(w, h) < 3 的丢掉。
4. 得分 = 外接矩形里所有像素概率的平均值；低于 `box_thresh` 的丢掉。
5. 向外扩：d = w·h·unclip_ratio / (2·(w + h))，矩形四边各向外扩 d。扩完后最短边 < 5 的丢掉。
6. 除以 s 换回原图坐标，x0、y0 向下取整，x1、y1 向上取整，裁到图片范围内。

**阅读顺序**：按矩形垂直中心排序；从上往下分行，一个框和当前行最后加入的框在垂直方向重叠超过两者中较矮者高度的一半，就算同一行，否则开新行；行内按 x0 从左到右。

**识别**：
1. 按矩形从原图（不是缩小后的图）裁出每一行。高 ≥ 宽 × 1.5 的当成竖排文字，逆时针转 90°。
2. 按宽高比从小到大排序，每 `rec_batch` 行一批。一批的输入宽度 W = ceil(48 × max(320/48, 本批最大宽高比))。每行缩放到高 48、宽 min(W, ceil(48 × 宽高比))：放大或缩小不超过一半时用双线性，缩小超过一半时用面积平均。右边用 0 补到 W。
3. 归一化：`v / 255 × 2 − 1`，通道顺序 B、G、R。
4. 输出先检查每个时间步 18385 个值的和是否约等于 1（判断模型里有没有带 softmax），没有就自己做 softmax。在报告里写明是哪种。
5. CTC 解码：每步取最大值的下标，合并连续重复，去掉 0；下标 k 对应字典第 k 行（从 1 数起），18384 是空格。置信度 = 保留下来的那些步的最大概率的平均值。去掉首尾空白；文字为空或置信度 < `score_thresh` 的行丢掉。
6. 结果恢复成阅读顺序。

`recognize_line`：整张图就是一行，矩形是整张图，直接走识别第 2 步开始的流程。

**`eval.rs`**（公开，测速程序和测试共用）：
- `pub fn normalize(s: &str) -> String`：全角 ASCII（U+FF01–U+FF5E）换成对应的半角，U+3000 换成空格，然后去掉所有空白字符。
- `pub fn cer(reference: &str, hypothesis: &str) -> f64`：两边先 `normalize`，按 Unicode 字符算编辑距离，除以参考文本的字符数。
- 一张图的识别结果按阅读顺序直接拼接（不加分隔符），和标准答案的 `lines` 直接拼接后比较。

**单元测试**（`cargo test -p ocr`，不依赖模型文件）：CTC 解码（重复、空白、空格、置信度）；连通块和外接矩形（两个分开的块、一个 L 形块、贴边的块）；扩框公式；阅读顺序（同一行两个框、上下两行、略有高低的同一行）；面积平均和双线性缩放（纯色图缩放后还是纯色、尺寸正确）；检测输入的通道顺序和补边；`normalize` 和 `cer`。

**集成测试** `crates/ocr/tests/testdata.rs`：`models/ppocrv5` 不存在就打印一行说明后直接通过。存在就用默认参数跑 `en-dark-2line`、`short-2line`、`en-article` 三张（用 `recognize`）和 `single-line`（用 `recognize_line`），要求每张 CER ≤ 0.05。达不到就照实报告，**不许为了通过调参数、改阈值或改标准答案**。

### 2. 测速程序 `crates/ocr/examples/bench.rs`

读 PNG 和 JSON 只在例子和测试里用：在 `[dev-dependencies]` 里加 `png = "0.18"` 和 `serde_json = "1"`。PNG 转成 BGRA 交给 `Image`。几个例子共用的代码（读用例、读 PNG、取进程内存）放 `crates/ocr/examples/common/mod.rs`。

参数（都有默认值，不带参数也能跑）：

```
--models DIR        默认 models/ppocrv5
--cases FILE        默认 crates/ocr/testdata/cases.json
--backend LIST      cpu,dml 的子集，默认 cpu
--threads LIST      默认 4
--det-max LIST      默认 960
--spin LIST         on,off 的子集，默认 off
--runs N            每张图热跑几次，默认 5
--only NAMES        只跑这些用例，逗号分隔
--line-mode         对 single 为 true 的用例，额外用 recognize_line 跑一遍，结果单独成行
--verbose           打印每张图识别出的每一行（文字、置信度、矩形）
--out FILE          结果 JSON，默认 .delegate/tmp/ocr-bench.json
```

对 backend × threads × det-max × spin 的每一种组合：新建 `Engine`（记两个模型的加载耗时），每张图先跑 1 次（记为冷），再跑 `--runs` 次，记中位数和最小值（total 以及各阶段）、行数、CER。每种组合结束时记录进程的工作集和私有内存（MB，用 `GetProcessMemoryInfo`）。

输出：每种组合一张 Markdown 表，列为 用例、尺寸、冷 ms、热中位 ms（检测前处理/检测/检测后处理/识别前处理/识别）、行数（识别/答案）、CER；表下一行写加载耗时、内存、所有用例热中位数之和、CER 平均值。全部结果写进 `--out`。

### 3. Windows 自带 OCR 对照 `crates/ocr/examples/winocr.rs`

用 `Windows.Media.Ocr` 识别同样的测试图，量速度和准确率，和 PP-OCRv5 对比。在 `[dev-dependencies]` 加 `windows = { version = "0.62", features = [...] }`，需要的 feature 自己查（`Media_Ocr`、`Graphics_Imaging`、`Globalization`、`Storage_Streams`、`Security_Cryptography`、`Foundation`、`Foundation_Collections`，取内存用的 `Win32_System_ProcessStatus`、`Win32_System_Threading` 等）。

- 本机装了 `en-US` 和 `zh-Hans-CN` 两种识别语言。两种语言各跑一遍全部用例。
- PNG 转 BGRA8 后，用 `CryptographicBuffer::CreateFromByteArray` 得到 `IBuffer`，再 `SoftwareBitmap::CreateCopyFromBuffer(..., BitmapPixelFormat::Bgra8, w, h)`。
- `OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&"en-US".into())?)`，`RecognizeAsync(&bitmap)?.get()?`（在普通线程上同步等待即可）。结果按 `Lines()` 的顺序拼接。
- 记录：创建引擎耗时、每张图冷跑和热跑中位数、CER、行数、最后的内存。输出格式和 bench 一样（没有分阶段的列）。参数只要 `--cases`、`--runs`、`--only`、`--verbose`、`--out`（默认 `.delegate/tmp/ocr-winocr.json`）。

### 4. 跑一遍并报告

跑下面这些（每条大约几十秒到几分钟），把每条的汇总行和你认为值得注意的现象写进报告，完整表格不用贴：

```
cargo test -p ocr --release
cargo run -p ocr --release --example bench -- --det-max 0,1600,1280,960,736 --verbose
cargo run -p ocr --release --example bench -- --threads 1,2,4,8 --spin on,off --det-max 960
cargo run -p ocr --release --example bench -- --backend dml --det-max 960
cargo run -p ocr --release --example bench -- --line-mode --only single-line
cargo run -p ocr --release --example winocr -- --verbose
```

DirectML 跑不起来就把错误写进报告，不要花时间排查。

## 验收标准

1. `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`（整个工作区）、`cargo test -p ocr --release` 都通过；集成测试达不到 CER ≤ 0.05 时如实报告。
2. 只改了 `crates/ocr/` 下的文件（`testdata/` 除外）和 `Cargo.lock`。没有新增上面列出以外的依赖。
3. 上面 6 条命令都跑过，报告里有每条的结果。
4. 报告里写明：识别模型输出是否已经做过 softmax；各阶段耗时里哪一段最大；有没有用例识别得明显不对（贴出识别结果和标准答案）。

报告写到 `.delegate/reports/0005-ocr-pipeline.md`。
