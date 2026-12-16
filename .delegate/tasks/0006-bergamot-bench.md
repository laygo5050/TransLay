# 0006 Bergamot 翻译：Rust 封装、测试和测速

## 背景

TransLay 要在本机把 OCR 认出的英文翻译成中文，引擎用 Bergamot（Firefox 离线翻译用的 C++ 库）。这一步先把它封装成独立的 Rust 库 `crates/mt`，再写测试和测速程序，量出速度、内存和译文质量，用来定参数。**这一步不接入 `crates/translay`，`crates/ocr` 也不要碰。**

已经准备好的东西（Claude 做的，已暂存，**这些文件一个都不要改**）：

- `crates/mt/cpp/translay_bergamot.h`：C 接口。**每个函数的语义以这个头文件的注释为准**，Rust 侧照它来。
- `crates/mt/cpp/translay_bergamot.cpp`、`translay_bergamot.cmake`、`inject.cmake`：C 接口的实现和构建配置。
- `tools/build-bergamot.ps1`：构建 `deps/bin/translay_bergamot.dll`（已经构建好）。只有确认 DLL 不存在时才需要跑它，要跑几分钟。
- `models/bergamot/enzh/`（不进版本库）：Firefox 的英→简中模型 2.2 版。`config.yml` 是 Firefox 用的参数，其余 4 个是模型、两个词表、短表。
- `crates/mt/testdata/en.json`：32 条英文测试语料。字段：`id`、`group`（ui / dialog / doc / web / chat / long / html）、`text`，`html` 为 true 的条目要用 HTML 模式翻译。

已知的事实：

- DLL 用 `/arch:AVX2` 编译，只依赖系统 DLL。
- 每个翻译线程（worker）第一次翻译时才建计算图、准备权重，所以第一次翻译慢。
- 上游把一次调用里的所有句子按 `mini-batch-words` 拼成批次，一个批次只由一个 worker 处理。批次大的话，worker 再多也只有一个在干活。这正是要测的。
- 英→中的译文用半角标点（`,` `?` `;` `:` `(` `)`），句子之间留一个空格，例如 `文本检测采用可区分的二进制网络(DBNet)。 每条检测到的线被裁剪,调整至48像素的高度`。所以要做第 2 节的后处理。
- 测试机：Intel i5-13400（6 大核 + 4 小核，16 线程）。

## 要做的事

### 1. 库 `crates/mt`

- `crates/mt/Cargo.toml`：`name = "mt"`，`version.workspace`、`edition.workspace`，`publish = false`。依赖只加 `windows = { version = "0.62", features = ["Win32_Foundation", "Win32_System_LibraryLoader"] }`。测速程序和测试要的 `serde_json = "1"`、取内存用的 windows feature（`Win32_System_ProcessStatus`、`Win32_System_Threading`）放 `[dev-dependencies]`。
- 根目录 `Cargo.toml` 的 `members` 里加上 `"crates/mt"`（只改这一处）。

接口（名字照抄，后面接入要用）：

```rust
/// 错误：包一层字符串，能从 std::io::Error 转换。不要为此加新依赖。
pub struct Error(String);   // 实现 Display、Debug、std::error::Error
pub type Result<T> = std::result::Result<T, Error>;

/// 加载好的 translay_bergamot.dll，Drop 时 FreeLibrary。
pub struct Library { /* HMODULE、DLL 路径、各函数指针 */ }
impl Library {
    /// path 为 Some 时只加载它；为 None 时依次找：当前 exe 所在目录、
    /// 编译时的工作区目录 concat!(env!("CARGO_MANIFEST_DIR"), "/../../deps/bin")（开发用）。
    /// 加载前先检查 CPU 支持 AVX2（is_x86_feature_detected!），不支持就返回错误，不要加载。
    /// 加载后调 tb_abi_version()，不等于 1 就返回错误。
    pub fn load(path: Option<&Path>) -> Result<Arc<Library>>;
    pub fn path(&self) -> &Path;
}

/// 一个翻译引擎（一个模型 + 若干 worker）。Drop 时 tb_engine_free。
pub struct Translator { /* Arc<Library>（保证 DLL 比引擎活得久）、引擎指针 */ }
impl Translator {
    /// config：模型目录里的 config.yml；overrides：覆盖的 YAML，如 "mini-batch-words: 64"；workers ≥ 1。
    pub fn new(lib: &Arc<Library>, config: &Path, overrides: Option<&str>, workers: usize) -> Result<Translator>;
    /// 每段一个结果，顺序和输入一致。html 为 true 时传 TB_FLAG_HTML。
    pub fn translate(&self, texts: &[&str], html: bool) -> Result<Vec<String>>;
}
```

要点：

- 用 `LoadLibraryW` 按完整路径加载，`GetProcAddress` 取 7 个函数（`tb_abi_version`、`tb_engine_new`、`tb_engine_free`、`tb_translate`、`tb_result_count`、`tb_result_text`、`tb_result_free`），用 `extern "C"` 函数指针类型保存。路径转 UTF-16 时注意结尾的 0。
- `config` 路径传给 C 时转成 UTF-8 加结尾 0（C 侧用 `std::ifstream` 打开，非 ASCII 路径可能打不开，这个限制写进注释即可，不用处理）。
- 错误缓冲区 1024 字节，取到第一个 0 为止，按 UTF-8 解码（`from_utf8_lossy`）。
- `translate`：结果用 `tb_result_text` 逐条复制成 `String`（`String::from_utf8`，不合法就返回错误），然后 `tb_result_free`。任何路径上都不能漏掉 `tb_result_free`。
- `Translator` 要 `Send + Sync`（头文件保证可以多线程同时调用 `tb_translate`），用 `unsafe impl` 并写注释说明依据。`Library` 同理。
- 所有 `unsafe` 块写一行 `// SAFETY:` 注释。

### 2. 中文标点后处理 `crates/mt/src/postprocess.rs`

`pub fn fix_zh_punct(s: &str) -> String`，在 `lib.rs` 里 `pub use`。规则（按字符扫描）：

- 定义「中日文字」：U+3400–U+4DBF、U+4E00–U+9FFF、U+F900–U+FAFF、U+20000–U+2FA1F（汉字），U+3040–U+30FF（假名）。定义「全角标点」：U+3000–U+303F、U+FF01–U+FF0F、U+FF1A–U+FF20、U+FF3B–U+FF40、U+FF5B–U+FF65，以及 `“ ” ‘ ’ — …`。两者合称「CJK」。
- 半角 `, ; : ? !`：前一个非空格字符是 CJK 时，换成 `， ； ： ？ ！`。（所以 `3:30`、`a, b` 不变。）
- 半角 `.`：前一个字符是中日文字（不含标点），并且后一个字符不存在、是空白或是 CJK 时，换成 `。`。（所以 `4.2`、`0.1.0`、`example.com` 不变。）
- 圆括号成对处理：`(` 的前一个非空格字符是 CJK，或后一个字符是 CJK，就换成 `（`，同时去掉 `(` 前面紧挨着的空格；和它配对的 `)`（按嵌套配对，同一字符串内）跟着换成 `）`。没换的 `(` 的配对 `)` 不换，没有配对的 `)` 不换。
- 空格：前一个字符是全角标点（包括上面刚换出来的），后一个字符是 CJK 时，去掉中间的空格（连续多个都去掉）。**两个汉字之间的空格不要去**（例如按钮文字 `保存 不要保存 取消`）。
- 其他字符原样保留。

单元测试至少覆盖：`文本检测采用可区分的二进制网络(DBNet)。 每条检测到的线被裁剪,调整至48像素的高度` → `文本检测采用可区分的二进制网络（DBNet）。每条检测到的线被裁剪，调整至48像素的高度`；`问题? 发送邮件` → `问题？发送邮件`；`版本 0.1.0(构建 2026-12-16)——保留所有权利。` → `版本 0.1.0（构建 2026-12-16）——保留所有权利。`；`使用 Ryzen 7 6800H 测量:3200 x 2000 时` → `使用 Ryzen 7 6800H 测量：3200 x 2000 时`；`参见第4.2节` 不变；`现在是下午3点半,不是吗?` → `现在是下午3点半，不是吗？`；`保存 不要保存 取消` 不变；纯英文、空串不变。

### 3. 测试语料的 Google 参考译文

`crates/mt/testdata/google.mjs`（Node，不加 npm 依赖）：读 `en.json`，逐条请求
`https://translate.googleapis.com/translate_a/single?client=gtx&sl=en&tl=zh-CN&dt=t&q=<URL 编码的原文>`，
把返回的 `data[0]` 里各段的 `[0]` 拼起来就是译文。每条之间等 1.5 秒；遇到 429 或网络错误等 10 秒重试，最多 3 次，还不行就跳过这条并打印。结果写进 `crates/mt/testdata/google-zh.json`：`{ "<id>": "<译文>", ... }`，按 en.json 的顺序。HTML 条目也照原文发（Google 会保留标签）。

**只跑一次**，生成的 `google-zh.json` 要放进改动里。连不上 Google 就在报告里写明，后面质量对比的 Google 列留空，其他照做。

### 4. 测试 `crates/mt/tests/smoke.rs`

DLL 或 `models/bergamot/enzh/config.yml` 不存在时打印一行说明后直接通过。存在时（都用 workers = 2）：

- `["Hello world"]` 的译文非空，含汉字。
- `[""]` 的译文是 `""`；`&[]` 返回空 `Vec`。
- 三段一起翻译，结果顺序和输入一致（用三段意思明显不同的句子，各自单独翻译的结果要和一起翻译的结果相同）。
- HTML：`Click <b>Save</b> to keep your changes.` 的译文含 `<b>` 和 `</b>` 各一个。
- 配置路径不存在时 `Translator::new` 返回 `Err`，错误信息非空（不能崩）。
- 并发：一个 `Translator`，4 个线程同时各翻译同样的 3 段，各重复 5 次，结果都和单线程顺序翻译的结果相同。
- 生命周期：同一个 `Library` 上先后建两个 `Translator`、各翻译一次、各自释放；再新建一个也能用。

### 5. 测速程序 `crates/mt/examples/bench.rs`

参数（都有默认值，不带参数也能跑）：

```
--dll PATH            默认按 Library::load(None) 的顺序找
--config FILE         默认 models/bergamot/enzh/config.yml
--cases FILE          默认 crates/mt/testdata/en.json
--google FILE         默认 crates/mt/testdata/google-zh.json（不存在就不比较）
--workers LIST        默认 1
--batch-words LIST    覆盖 mini-batch-words，默认 1024
--alignment LIST      soft,off 的子集，默认 soft；off 即覆盖 "alignment: ''"（此时跳过 html 条目）
--runs N              每条热跑几次，默认 5
--only IDS            只跑这些条目，逗号分隔
--verbose             打印每条的原文、译文（后处理后）、Google 译文
--out FILE            结果 JSON，默认 .delegate/tmp/mt-bench.json
--quality FILE        质量对照表，默认 .delegate/tmp/mt-quality.md
```

开头记一次 `Library::load` 的耗时和 DLL 文件大小。然后对 workers × batch-words × alignment 的每种组合：

1. 新建 `Translator`，记耗时和之后的进程内存（私有内存、工作集，MB，用 `GetProcessMemoryInfo` 的 `PROCESS_MEMORY_COUNTERS_EX`）。
2. **首次翻译**：用 `doc-1` 翻译一次，记耗时和之后的内存。
3. **逐条**：每条先跑 1 次（不计），再跑 `--runs` 次，记中位数和最小值（ms）、原文字符数、译文字符数。
4. **整屏场景**（模拟一张截图里有多段文字，一次调用传多段）：
   - `screen-doc`：group 为 doc 的 7 段一次翻译；
   - `screen-ui`：group 为 ui 和 dialog 的 15 段一次翻译；
   - `screen-long`：`long-1` 按句号切成句子，每句当一段，一次翻译。
   每个场景先跑 1 次再跑 `--runs` 次，记中位数和最小值。
5. 组合结束时记私有内存、工作集、峰值工作集。然后释放 `Translator`，再记一次私有内存（看释放得干不干净）。
6. 记下每条（后处理后）的译文。和第一种组合的译文比较，数出不同的条数（批次组成变了，译文会不会变）。

**质量**：第一种组合的译文（`fix_zh_punct` 之后）和 Google 译文逐条比较：

- 算 chrF（字符 n-gram F 分数，n = 1..6，β = 2；先去掉两边所有空白；实现照 sacrebleu 的 chrF 定义，自己写，不加依赖），记每条的分数和平均分。
- 写 `--quality` 文件：一张 Markdown 表，列为 id、原文、Bergamot（后处理前）、Bergamot（后处理后）、Google、chrF。

输出：每种组合一张 Markdown 表打印到标准输出（列：id、字符数、冷 ms、热中位 ms、热最小 ms），表下一行写：新建耗时、首次翻译耗时、各阶段内存、三个整屏场景的中位数、和第一种组合译文不同的条数、平均 chrF（只有第一种组合有）。最后打印一张汇总表：每种组合一行，列为 workers、batch-words、alignment、首次翻译 ms、所有条目热中位数之和、三个整屏场景的中位数、峰值工作集 MB。全部结果写进 `--out`。

### 6. 跑一遍并报告

```
cargo fmt --all
cargo clippy --all-targets
cargo test -p mt --release
node crates/mt/testdata/google.mjs
cargo run -p mt --release --example bench -- --verbose
cargo run -p mt --release --example bench -- --workers 1,2,4,8 --batch-words 1024,256,64,16
cargo run -p mt --release --example bench -- --workers 1,4 --alignment soft,off
```

fmt 和 clippy 要求没有警告（整个工作区）。报告里写每条命令的汇总表或关键数字（完整表格不用贴，结果在 JSON 里），以及你认为值得注意的现象：哪种组合整屏场景最快、worker 多了内存涨多少、批次大小变了译文变不变、释放后内存回没回去、质量对照表里明显的错译（举 3–5 个例子）。

## 验收标准

1. `cargo build --all-targets`、`cargo clippy --all-targets`（无警告）、`cargo fmt --all -- --check` 通过。
2. `cargo test -p mt --release` 全部通过，第 2 节列出的后处理例子都有测试。
3. `crates/mt/cpp/`、`tools/build-bergamot.ps1`、`crates/ocr/`、`crates/translay/`、`crates/mt/testdata/en.json` 没有任何改动。
4. bench 三条命令都能跑完，`.delegate/tmp/` 下有 JSON 和质量对照表；报告里的数字和 JSON 一致。
5. 没有新增第三方依赖（serde_json 只在 dev-dependencies）。

## 报告

写到 `.delegate/reports/0006-bergamot-bench.md`，格式见 `.delegate/RULES.md`。如果发现 C 接口有 bug（崩溃、死锁、结果错位），不要改 C++，把复现方法写进报告。
