# 0011 OCR 内存：压检测的峰值和残留、识别输出免复制、DirectML 改成可选

## 背景

TransLay 每次弹出遮罩时，后台会对鼠标所在的整块屏幕做一次文字检测（"提前计算"），点翻译时再逐行识别。实测程序峰值提交内存 1159MB、工作集 783MB，其中约 690MB 来自 ONNX Runtime 的 CPU 内存池：

- 100% 缩放的 2560×1440 屏幕，检测输入长边是 1920（`crates/translay/src/worker.rs` 的 `det_max_side`）。RESEARCH 第 3 节"内存"一段实测过：长边 960 时私有内存 293MB，1920 时 690MB。
- 内存池停在用过的最大值不还；默认扩容策略按 2 的幂翻倍，会多申请。
- 检测每次弹出只跑 1 次；识别每次翻译要跑很多次（每行 1 次，`rec_batch = 1`）。关掉整个内存池会让识别慢 3–4 倍，所以不能一刀切。

另外两处顺手做：

- `run_f32`（`crates/ocr/src/lib.rs`）把模型输出整块 `to_vec()` 复制一遍。识别输出是 `[n, T, 18385]` 的 f32，长行一次约 11MB，白复制。
- `crates/ocr/Cargo.toml` 给 `ort` 开了 `directml` feature，导致 `translay.exe` 一启动就加载 DirectML.dll（17.7MB），但程序默认只用 CPU 后端。

**目标：检测之后内存要退回去，峰值尽量低；检测、识别速度变慢不超过 10%；识别结果（框和文字）与改动前完全一致。**

## 涉及的文件（只改这些）

- `crates/ocr/src/lib.rs`
- `crates/ocr/src/rec.rs`
- `crates/ocr/Cargo.toml`
- `crates/ocr/examples/bench.rs`（只为 DirectML 改成可选时让它还能编译）
- 新建 `crates/ocr/examples/mem.rs`
- 报告：`.delegate/reports/0011-ocr-memory.md`

`crates/translay` 一个文件都不要改。它用 `..ocr::Options::default()` 构造参数，所以你选定的方案要做成 `Options::default()` 的默认行为，translay 不改代码就能用上。

## 要做的事

### 1. 内存测量程序 `crates/ocr/examples/mem.rs`

模拟程序里的真实用法，单进程依次执行，每一步结束后打印一行：当前私有提交（`PROCESS_MEMORY_COUNTERS_EX.PrivateUsage`）、峰值提交（`PeakPagefileUsage`）、当前工作集、峰值工作集，单位 MB，以及这一步的耗时。

1. 启动后、加载模型前（基线）
2. `Engine::new`
3. `detect`：`fullscreen-ui-1x.png`（1920×1080），`det_max_side = 1920`（模拟 100% 缩放的大屏）
4. `detect`：`fullscreen-doc.png`（3200×2000），`det_max_side = 1600`（模拟 200% 缩放）
5. `recognize`：`en-article.png`，`det_max_side = 1600`（模拟一次普通翻译）
6. 第 3–5 步再各跑 4 次，打印检测和识别的耗时中位数
7. drop 掉 `Engine` 之后

参数：`--models DIR`（默认 `models/ppocrv5`）、`--images DIR`（默认 `crates/ocr/testdata/images`），以及每个候选方案的开关（见第 2 节），方便同一个程序对比。读 PNG、取内存的写法参考 `examples/bench.rs` 和 `examples/common/`。

### 2. 检测的内存方案：逐个实测，选最好的做默认

候选方案（ort 版本固定为 `=2.0.0-rc.15`，ONNX Runtime 1.31。API 去 `~/.cargo/registry/src/*/ort-2.0.0-rc.15/` 里查，不要凭印象写）：

- **A. 检测跑完收缩内存池**：检测的 `session.run` 用带 RunOptions 的版本，设 config 项 `memory.enable_memory_arena_shrinkage` = `cpu:0`。识别不设。
- **B. 检测会话不用内存池**：检测会话的 CPU EP 设 `with_arena_allocator(false)`（并关 memory pattern），识别会话保持现状。
- **C. 内存池按需扩容**：扩容策略改成 kSameAsRequested，不按 2 的幂翻倍。ort rc.15 如果没有暴露这个设置，就在报告里写明查过哪里、为什么做不了，跳过。
- **D. A 和 C 组合**（C 做得了的话）。

每个方案都用 `mem.rs` 测一遍，基线（现状）也测。都用 release：`cargo run -p ocr --release --example mem -- ...`。每个方案至少跑 2 遍，看数字稳不稳。

选择标准，按顺序：

1. 检测、识别的耗时中位数都不比基线慢 10% 以上。
2. 第 3 步之后的峰值提交，以及第 5 步之后的当前私有提交，越低越好。
3. 能做到的话，`Options` 加字段控制（比如 `det_arena: DetArena` 枚举，或几个 bool，命名你定，每个字段写一行中文注释），默认值设成选中的方案。

### 3. 识别输出免复制

- `run_f32` 不再对输出 `to_vec()`。检测、识别分别直接在 ORT 输出的切片上做后处理（检测的 `det::postprocess` 本来就收 `&[f32]`；识别的 `rec::decode_batch` 改成收 `&[f32]`）。
- 输出已经是概率（`is_probability` 为真，PP-OCRv5 就是这样）时不能有整块复制。不是概率时，对每一行（`classes` 个数）复制到一个小的临时缓冲做 softmax 再解码，不要整块复制。
- `rec.rs` 里已有的单元测试要继续通过；签名变了就跟着改调用，不要删测试。

### 4. DirectML 改成可选 feature

- `crates/ocr/Cargo.toml`：加 `[features]`，`directml = ["ort/directml"]`，默认不开；`ort` 依赖去掉 `features = ["directml"]`。
- `Backend::DirectMl` 和 `session()` 里 DirectML 的分支用 `#[cfg(feature = "directml")]` 包起来；没开 feature 时，`Backend` 枚举里也没有 `DirectMl` 这一项。
- `examples/bench.rs` 里用到 `Backend::DirectMl` 的两处，也跟着用 cfg 包起来，没开 feature 时 `--backend dml` 报"未启用 directml feature"。
- 验证：`cargo build -p translay --release` 之后，`target\release\translay.exe` 的导入表里没有 DirectML.dll。在 VS 开发者环境里跑 `dumpbin /dependents target\release\translay.exe` 看，把输出贴进报告。**translay.exe 可能正在运行而无法覆盖**：遇到"拒绝访问"就不要结束进程，在报告里写明，改用 `cargo build -p translay --release --target-dir .delegate/tmp/target-0011` 编到别处再查（这样会从头编译，慢一点没关系）。

## 怎么测

全部用 release：

```
cargo fmt
cargo clippy --all-targets
cargo test -p ocr --release
cargo run -p ocr --release --example mem -- <各方案开关>
cargo run -p ocr --release --example bench -- --runs 3
```

- **结果一致性**：用 `bench`（或在 `mem.rs` 里加 `--dump` 选项）把 11 张测试图的识别结果（每行的框和文字）在基线和选中方案下各输出一份，逐行比较，必须完全相同。比较方法和结果写进报告。
- `bench` 的总耗时和改动前比，不能慢 10% 以上。改动前的数字先跑一遍记下来。

## 验收标准

1. `cargo fmt`、`cargo clippy --all-targets` 没有警告；`cargo test -p ocr --release` 通过。
2. 报告里有一张表：每个方案（含基线）`mem.rs` 每一步的私有提交、峰值提交、工作集，以及检测、识别耗时中位数。
3. 选中方案的默认行为：第 3 步后的峰值提交、第 5 步后的私有提交明显低于基线，检测、识别都不慢 10% 以上。
4. 11 张图的识别结果和改动前完全相同。
5. 识别路径上没有对整块输出的复制。
6. 不开 `directml` feature 时 `translay.exe` 不导入 DirectML.dll；`cargo build -p ocr --release --features directml --examples` 也能编译通过。
7. 只改了"涉及的文件"里列出的文件。
