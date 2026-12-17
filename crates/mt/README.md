# mt

本地机器翻译（英译中），用 Firefox 同款的 Bergamot 引擎（[mozilla/translations](https://github.com/mozilla/translations) 的 `inference/`，即 bergamot-translator + marian）。

- `cpp/`：C 接口 `translay_bergamot.h` 和实现，编译成 `translay_bergamot.dll`。
- `src/lib.rs`：Rust 侧，运行时 `LoadLibraryW` 加载 DLL，不需要导入库。
- `src/postprocess.rs`：`fix_zh_punct`，把模型输出的半角标点、句号后的空格改成中文排版。
- `tests/smoke.rs`：要 DLL 和模型才跑得起来。
- `examples/mtbench.rs`：测速和质量对照，见下文。
- `testdata/`：32 条英文语料（`en.json`）、Google 翻译的参考译文（`google-zh.json`，用 `google.mjs` 生成）。

## 模型

不进仓库，`tools/fetch-models.ps1` 下载到 `models/bergamot/enzh/` 并写好 `config.yml`。来源是 Firefox 的 Remote Settings（`translations-models` 集合），en→zh-Hans 2.2 版，共约 52MB：

| 文件 | 大小 |
|---|---:|
| `model.enzh.intgemm.alphas.bin` | 43.8MB |
| `lex.50.50.enzh.s2t.bin`（短表） | 6.5MB |
| `srcvocab.enzh.spm` / `trgvocab.enzh.spm` | 0.8MB + 0.8MB |

SHA-256 写在 `fetch-models.ps1` 里。许可证 MPL-2.0（mozilla/firefox-translations-models、mozilla/translations）。`config.yml` 照抄 Firefox 的设置：贪心解码（beam 1）、int8 矩阵乘、`max-length-break 128`、`mini-batch-words 1024`。

## 构建 DLL

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\build-bergamot.ps1
```

需要 Visual Studio 2022 Build Tools（C++ 工作负载，自带 CMake 和 Ninja）和 git。脚本把 mozilla/translations 固定在一个提交上，只检出 `inference/` 和用得到的 4 个子模块（ssplit-cpp、sentencepiece、intgemm、ruy），另外下载并编译 PCRE2 10.39，源码共约 100MB，都放在 `deps/`（不进 git）。产物在 `deps/bin/`：

- `translay_bergamot.dll` 6.5MB，静态 CRT，只依赖 KERNEL32、SHELL32、dbghelp。
- `translay_bergamot.pdb` 12MB，调试用，不发布。

编译用 `/arch:AVX2`，**CPU 必须支持 AVX2**（2013 年以后的 Intel、2015 年以后的 AMD）。`Library::load` 加载前会检查，不支持就返回错误，不会崩。

`Library::load(None)` 先找 exe 所在目录，再找编译时的 `deps/bin`，所以 `cargo test`、`cargo run --example` 不用复制 DLL。

脚本在每次检出之后改 marian 的 `tensor_allocator.h`（只动非 WASM 分支，bergamot-translator 自己的源码不动）：工作区扩容从 128MB 改为 `-GrowMB`，默认 1MB。原生版按 128MB 取整申请，1 个线程私有提交约 395MB，工作集只有约 170MB。改成 1MB 后私有提交降到约 164MB（4MB 和 16MB 约 170MB，32MB 约 203MB），峰值工作集仍约 296MB。mtbench（1 个线程，各两遍）首句和全部用例的热中位数之和都不比改动前慢，32 条译文逐字相同，所以默认用 1。

## 用法和注意事项

```rust
let lib = mt::Library::load(None)?;
let tr = mt::Translator::new(&lib, Path::new("models/bergamot/enzh/config.yml"), None, 1)?;
let out = tr.translate(&["Save changes", "The file could not be found."], false)?;
let out: Vec<String> = out.iter().map(|s| mt::fix_zh_punct(s)).collect();
```

- 一次传入一屏的所有段落，比逐段调用快（引擎自己拼批次）。`Translator` 可以跨线程共享，同时调用也安全。
- `workers` 是翻译线程数。默认 1MB 扩容时，1 个线程私有提交约 164MB、工作集约 170MB（补丁前提交约 395MB）。建议 1，最多 2。
- `Translator::new` 会按顺序为每个线程预先建好计算图（各翻译一句 "Hello."）。上游是第一次翻译时各线程同时建，多线程时会崩，所以必须提前建。
- **Windows 的节能调度**：没有前台窗口的进程会被放到小核（E 核）上，翻译慢 2.5 倍以上。用 `SetProcessInformation(ProcessPowerThrottling)` 关掉 `EXECUTION_SPEED` 节流就好了，`mtbench` 默认这样做，`--eco` 保留系统默认。TransLay 主程序也要在启动时关掉。
- **HTML 模式不能用**：`html = true` 时标签会变成空标签挪到句首（`<b></b>单击“保存”以保留您的更改。`），是模型对齐信息的问题，Firefox 的 Python 路径也一样。
- **一个进程同一时刻只能有一个 `Translator`**：上游每个引擎都注册同名的全局日志器。前一个 drop 之前再创建会返回错误。以后要加中译英，在 C++ 侧让两个模型共用一个 `AsyncService`。
- 模型路径里可以有中文。上游自己开文件时只认 ASCII 路径（判断存在按 UTF-8、打开却按系统代码页），所以 DLL 先用宽字符路径把所有文件读进内存再交给上游。
- 模型输出是半角标点，句号后还有空格，显示前过一遍 `fix_zh_punct`。

## 测速

```powershell
cargo run -p mt --release --example mtbench -- --workers 1,2,4
```

参数：`--batch-words 256,1024`、`--alignment soft,off`、`--runs 5`、`--only ui-1,doc-2`、`--verbose`（打印每条译文）、`--eco`。结果写到 `.delegate/tmp/mt-bench.json` 和 `mt-quality.md`（逐条对照 Google，算 chrF）。实测数据见 `research/RESEARCH.md` 第 4 节。

## 第三方许可证

发布 DLL 时要附上各自的许可证文本：

- bergamot-translator（mozilla/translations 的 `inference/`）：MPL-2.0。按文件生效的弱 copyleft，我们没改它的文件，只需在发布说明里写明源码地址和提交号。
- marian、intgemm：MIT。ruy、sentencepiece、ssplit-cpp：Apache-2.0。PCRE2、cpuinfo：BSD。
- 模型：MPL-2.0，同样注明来源即可。
