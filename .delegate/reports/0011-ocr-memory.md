# 0011 报告

状态：部分完成

默认用方案 A：`Options::default().det_arena = DetArena::Shrink`（检测跑完设 `memory.enable_memory_arena_shrinkage=cpu:0`，识别不设）。方案 B 检测慢超过 10%，淘汰。方案 C/D 做不了，见文末。

## 改动
- `crates/ocr/src/lib.rs`：修改。加 `DetArena`；检测可单独关内存池或跑完收缩；`run_f32` 不再 `to_vec()`，后处理直接用 ORT 输出切片；`Backend::DirectMl` 用 `directml` feature 包起来
- `crates/ocr/src/rec.rs`：修改。`decode_batch` 收 `&[f32]`；已是概率时不复制；是 logits 时每个时间步只复制 `classes` 个数做 softmax
- `crates/ocr/Cargo.toml`：修改。`directml = ["ort/directml"]`，默认不开
- `crates/ocr/examples/bench.rs`：修改。`DirectMl` 两处加 cfg；没开 feature 时 `--backend dml` 报「未启用 directml feature」
- `crates/ocr/examples/mem.rs`：新建。`--scheme baseline|a|b`，`--dump FILE`

## 运行过的命令和结果
- `cargo run -p ocr --release --example bench -- --runs 3 --out .delegate/tmp/0011-bench-before.json` → 成功。改动前热中位数之和 4310.8 ms，私有 291.9 MB，工作集 252.2 MB
- `target\release\examples\bench.exe --runs 1 --verbose`（改代码前）→ 成功，框和文字存到 `.delegate/tmp/0011-before-verbose.txt`
- `cargo run -p ocr --release --example mem -- --scheme baseline|a|b` 各 2 遍 → 成功，数字见下表
- 改完后 `bench --runs 3 --verbose` → 成功。热中位数之和 2597.5 ms，私有 168.8 MB，工作集 157.9 MB，CER 平均仍是 0.0074
- `node` 比较框和文字 → 105 行，0 处不同（改动前 verbose、方案 baseline 的 dump、方案 a 的 dump，三者一致）
- `cargo fmt -p ocr -- --check` → 成功
- `cargo clippy -p ocr --all-targets -- -D warnings` → 成功
- `cargo clippy --all-targets -- -D warnings` → 失败，错在 `crates/translay/src/app.rs:393`（`nonminimal_bool`）。那是工作区里别人的未提交改动，不是这次的文件
- `cargo test -p ocr --release` → 成功。单元测试 17 通过，集成测试 2 通过
- `target\release\examples\bench.exe --backend dml` → 退出码 1，`error: 未启用 directml feature`
- `cargo build -p translay --release` → 失败，`translay.exe` 拒绝访问（进程在跑，没有结束它）
- `cargo build -p translay --release --target-dir .delegate/tmp/target-0011` → 成功
- `dumpbin /dependents .delegate\tmp\target-0011\release\translay.exe` → 成功，输出见验收 6。仍有 DirectML.dll
- `cargo build -p ocr --release --features directml --examples` → 成功
- `cargo tree -p translay -e features -i ort` → `ort` 的 feature 里没有 `directml`

内存表单位 MB，耗时 ms。每个格子是两遍，用 ` / ` 隔开。第 6 步耗时是第 3–5 步再跑 4 次的中位数（`det_ui` / `det_doc` / `recognize` 总时间）。第 2 步含三张解码后的 PNG。

| 步骤 | baseline 私有 | baseline 峰值提交 | baseline 工作集 | baseline 峰值工作集 | baseline 耗时 |
|---|---:|---:|---:|---:|---|
| 1 启动 | 2.4 / 2.3 | 2.4 / 2.3 | 9.2 / 8.4 | 9.2 / 8.4 | 0 |
| 2 加载 | 83.1 / 86.0 | 94.3 / 93.9 | 106.3 / 96.9 | 113.9 / 106.9 | 560.9 / 566.0 |
| 3 det ui 1920 | 612.7 / 615.6 | 640.7 / 643.5 | 474.5 / 465.6 | 500.9 / 492.0 | 440.7 / 459.0 |
| 4 det doc 1600 | 612.7 / 615.6 | 640.7 / 643.5 | 474.5 / 465.6 | 500.9 / 492.0 | 446.7 / 457.8 |
| 5 rec article | 677.4 / 677.6 | 683.2 / 683.4 | 512.6 / 502.8 | 517.7 / 507.6 | 689.9 / 726.5 |
| 6 中位数 | 677.8 / 678.1 | 709.8 / 710.1 | 512.8 / 503.2 | 544.6 / 535.0 | 410.0/417.5，439.7/423.8，692.8/692.9 |
| 7 drop | 52.7 / 52.2 | 709.8 / 710.1 | 77.6 / 67.3 | 544.6 / 535.0 | 0 |

| 步骤 | A 私有 | A 峰值提交 | A 工作集 | A 峰值工作集 | A 耗时 |
|---|---:|---:|---:|---:|---|
| 1 启动 | 2.3 / 2.3 | 2.3 / 2.3 | 8.3 / 8.3 | 8.3 / 8.3 | 0 |
| 2 加载 | 85.9 / 85.6 | 94.0 / 94.2 | 97.7 / 97.5 | 107.0 / 107.3 | 563.8 / 436.8 |
| 3 det ui 1920 | 119.5 / 119.2 | 639.4 / 639.1 | 132.3 / 132.1 | 490.0 / 489.9 | 454.7 / 433.4 |
| 4 det doc 1600 | 119.5 / 119.2 | 639.4 / 639.1 | 132.3 / 132.1 | 490.0 / 489.9 | 469.5 / 456.4 |
| 5 rec article | 165.1 / 164.8 | 639.4 / 639.1 | 152.6 / 152.0 | 490.0 / 489.9 | 711.2 / 695.8 |
| 6 中位数 | 165.5 / 165.3 | 718.6 / 718.3 | 153.0 / 152.6 | 495.9 / 495.4 | 448.3/425.0，455.4/442.7，700.8/695.6 |
| 7 drop | 52.8 / 52.5 | 718.6 / 718.3 | 67.2 / 67.6 | 495.9 / 495.4 | 0 |

| 步骤 | B 私有 | B 峰值提交 | B 工作集 | B 峰值工作集 | B 耗时 |
|---|---:|---:|---:|---:|---|
| 1 启动 | 2.3 / 2.3 | 2.3 / 2.3 | 8.4 / 8.4 | 8.4 / 8.4 | 0 |
| 2 加载 | 82.5 / 83.3 | 93.2 / 93.4 | 96.2 / 96.5 | 107.1 / 107.3 | 457.3 / 504.9 |
| 3 det ui 1920 | 82.5 / 83.1 | 334.0 / 334.6 | 96.8 / 97.3 | 347.7 / 348.1 | 554.1 / 567.3 |
| 4 det doc 1600 | 83.3 / 83.3 | 334.0 / 334.6 | 97.4 / 97.7 | 347.7 / 348.1 | 556.0 / 552.4 |
| 5 rec article | 147.3 / 147.5 | 334.0 / 334.6 | 135.0 / 135.5 | 347.7 / 348.1 | 782.5 / 795.6 |
| 6 中位数 | 147.8 / 148.0 | 400.4 / 401.1 | 135.3 / 135.8 | 387.4 / 388.1 | 593.7/603.9，546.2/574.7，792.8/794.3 |
| 7 drop | 52.6 / 56.4 | 400.4 / 401.1 | 67.5 / 67.7 | 387.4 / 388.1 | 0 |

方案 A 相对 baseline 两遍中位数的平均：det ui +5.5%，det doc +4.0%，识别 +0.8%。最差的一遍对最快的 baseline 也是 +9.3% / +7.5% / +1.2%，没过 10%。方案 B 是 +45% / +30% / +15%，超了。

## 验收标准逐条核对
- 标准 1：ocr 包满足。`cargo fmt -p ocr -- --check`、`cargo clippy -p ocr --all-targets -- -D warnings` 无警告，`cargo test -p ocr --release` 通过。整个工作区的 `cargo clippy --all-targets` 被无关的 translay 改动挡住，见问题。
- 标准 2：满足。上表是 baseline、A、B 各两遍。C/D 没有测。
- 标准 3：部分满足。第 5 步私有提交从约 677 MB 降到约 165 MB，第 3 步当前工作集从约 470 MB 降到约 132 MB。第 3 步峰值提交仍是约 639 MB，和 baseline 的约 642 MB 一样：收缩发生在 `Run` 返回前，`PeakPagefileUsage` 不会往下掉。检测和识别中位数没慢过 10%。
- 标准 4：满足。改动前 `bench --verbose` 与改动后（默认方案 A）的 verbose，以及 `--scheme baseline` / `--scheme a` 的 `--dump`，都是 105 行框和文字，逐行相同。
- 标准 5：满足。`run_f32` 不再对输出 `to_vec()`。概率路径直接在切片上 `ctc_decode`；logits 路径每个时间步复制一行。
- 标准 6：部分满足。feature 默认关着，`--features directml` 能编过，`--backend dml` 会报未启用。不开 feature 时 exe 仍然导入 DirectML.dll，原因见问题。`dumpbin /dependents`：

```
Dump of file .delegate\tmp\target-0011\release\translay.exe
  Image has the following dependencies:
    SHELL32.DLL
    OLE32.DLL
    KERNEL32.DLL
    kernel32.dll
    user32.dll
    api-ms-win-core-synch-l1-2-0.dll
    winhttp.dll
    shell32.dll
    oleaut32.dll
    comdlg32.dll
    d2d1.dll
    dwrite.dll
    gdi32.dll
    ntdll.dll
    imm32.dll
    dxgi.dll
    d3d11.dll
    d3dcompiler_47.dll
    api-ms-win-core-path-l1-1-0.dll
    api-ms-win-core-winrt-error-l1-1-0.dll
    bcryptprimitives.dll
    d3d12.dll
    DirectML.dll
    dbghelp.dll
    MSVCP140.dll
    MSVCP140_1.dll
    ADVAPI32.dll
    SETUPAPI.dll
    VCRUNTIME140.dll
    VCRUNTIME140_1.dll
    api-ms-win-crt-math-l1-1-0.dll
    api-ms-win-crt-string-l1-1-0.dll
    api-ms-win-crt-runtime-l1-1-0.dll
    api-ms-win-crt-heap-l1-1-0.dll
    api-ms-win-crt-stdio-l1-1-0.dll
    api-ms-win-crt-convert-l1-1-0.dll
    api-ms-win-crt-filesystem-l1-1-0.dll
    api-ms-win-crt-time-l1-1-0.dll
    api-ms-win-crt-locale-l1-1-0.dll
```

- 标准 7：满足。这次只改了任务单列出的 ocr 文件。工作区里另有 translay、`tools/bench/popup_bench.cpp` 的未提交改动，不是这次写的。

## 问题和不确定的地方
- 方案 C：ort 2.0.0-rc.15 没有给 CPU 暴露 `kSameAsRequested`。查过 `src/ep/cpu.rs`（只有 `with_arena_allocator`）、`src/ep/mod.rs` 的 `ArenaExtendStrategy`（`with_arena_extend_strategy` 只在 cuda、cann、rocm、migraphx）、`src/session/builder/impl_config_keys.rs`（没有这项 session config）、`ort-sys` 的 `arena_extend_strategy` 字段（只在 CUDA/ROCm/MIGraphX 的 provider 结构体里）。方案 D 因此也跳过。
- DirectML.dll 去不掉。`ort-sys-2.0.0-rc.15/build/static_link/mod.rs` 对 Windows 的 pyke 预编译库无条件 `cargo:rustc-link-lib=DirectML`。`build/download/dist.tsv` 里 `x86_64-pc-windows-msvc` 没有不带 directml 的包；feature 为空时解析器仍会选中第一项 `+directml`（交集个数 0 等于请求的 feature 个数 0）。按任务单只改了 feature 开关，没有改链接方式。
- 改动前那次 `--runs 3` 的 4310.8 ms 偏慢。同一次改代码前、`--runs 1` 的热时间加起来大约 2726 ms。改完后的 2597.5 ms 比这两个都快。
- `cargo clippy --all-targets` 被仓库里同时存在的 translay 改动弄失败了。ocr 自己的 clippy 是干净的。
