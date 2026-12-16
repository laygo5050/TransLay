# 0006-bergamot-bench 报告

状态：完成

## 改动

- `Cargo.toml`：workspace members 加上 `crates/mt`（只改这一处）
- `Cargo.lock`：cargo 因新 crate 自动更新
- `crates/mt/Cargo.toml`：新建。依赖只有 windows 0.62；serde_json 和进程内存相关的 windows feature 只在 dev-dependencies
- `crates/mt/src/lib.rs`：新建。LoadLibraryW 加载 DLL，`Library` / `Translator` / `Error`
- `crates/mt/src/postprocess.rs`：新建。`fix_zh_punct`，并从 lib.rs `pub use`
- `crates/mt/tests/smoke.rs`：新建
- `crates/mt/examples/mtbench.rs`：新建
- `crates/mt/testdata/google.mjs`：新建
- `crates/mt/testdata/google-zh.json`：新建。32/32 条，Google 都取到了

未改：`crates/mt/cpp/`、`tools/build-bergamot.ps1`、`crates/ocr/`、`crates/translay/`、`crates/mt/testdata/en.json`。DLL 没重编。

## 运行过的命令和结果

- `cargo fmt --all` → 成功
- `cargo fmt --all -- --check` → 成功（最后一次改 bench 的 stdout flush 之后又跑过 `cargo fmt --all`）
- `cargo clippy -p mt --all-targets -- -D warnings` → 成功，mt 无警告
- `cargo clippy --all-targets` → 退出码 0。警告只在未改的 ocr、translay：`chunks_exact` / `chunks_exact_mut`。mt 没有
- `cargo build --all-targets` → 第一次 LNK1104（ocr 和 mt 的 example 都叫 bench，并发链到同一个 `target/debug/examples/bench.exe`）。重跑成功。cargo 打了 filename collision 警告
- `cargo test -p mt --release` → 11 passed
- `node crates/mt/testdata/google.mjs` → 成功，32 ok，0 skip，约 71 秒。只跑了一次
- `cargo run -p mt --release --example bench -- --verbose` → 成功。结果在 `.delegate/tmp/mt-bench-verbose.json`、`mt-quality-verbose.md`（默认文件名后来被第三次覆盖，这两份是拷贝）
- `cargo run -p mt --release --example bench -- --workers 1,2,4,8 --batch-words 1024,256,64,16` → 退出码 0。1024 和 256 有数；64 和 16 在 `tb_engine_new` 失败，记进 JSON 后继续。拷贝：`mt-bench-workers.json`、`mt-quality-workers.md`
- `cargo run -p mt --release --example bench -- --workers 1,4 --alignment soft,off` → 成功。当前默认文件就是这次：`.delegate/tmp/mt-bench.json`、`.delegate/tmp/mt-quality.md`

下面的数字是 JSON 四舍五入到 1 位（chrF 2 位），和程序打印一致。列：workers / batch / alignment / 首句 ms / 逐条热中位合计 / screen-doc / screen-ui / screen-long / diff / chrF / 结束私有 MB / 峰值工作集 MB / 释放后私有 MB。

`--verbose`（load 10.4 ms，DLL 6,820,352 字节。new 185.4 ms，建完私有 64.3 MB。首句后私有 392.7 MB）：

| w | batch | align | 首句 | 热合计 | doc | ui | long | diff | chrF | 私有 | 峰值 | 释放后 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1024 | soft | 182.5 | 1625.2 | 583.7 | 333.3 | 314.1 | 0 | 59.05 | 394.5 | 296.7 | 7.1 |

workers × batch（load 11.1 ms）。64/16 全是 `Fatal: max-length-break > mini-batch-words  will lead to sentences longer than what can fit in a batch.`

| w | batch | align | 首句 | 热合计 | doc | ui | long | diff | chrF | 私有 | 峰值 | 释放后 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1024 | soft | 181.8 | 1629.7 | 515.5 | 377.0 | 329.9 | 0 | 59.05 | 394.2 | 295.9 | 6.9 |
| 1 | 256 | soft | 188.4 | 1679.1 | 529.2 | 332.9 | 306.6 | 0 | | 396.7 | 300.3 | 7.1 |
| 2 | 1024 | soft | 186.6 | 1595.7 | 392.1 | 322.5 | 244.4 | 0 | | 768.8 | 388.0 | 10.0 |
| 2 | 256 | soft | 185.1 | 1687.9 | 434.4 | 326.5 | 262.1 | 0 | | 768.3 | 389.0 | 9.5 |
| 4 | 1024 | soft | 184.0 | 1659.4 | 306.0 | 318.4 | 141.4 | 0 | | 1510.5 | 641.5 | 11.4 |
| 4 | 256 | soft | 179.6 | 1557.9 | 271.3 | 299.5 | 153.2 | 0 | | 1512.5 | 641.7 | 16.6 |
| 8 | 1024 | soft | 182.9 | 1690.9 | 267.2 | 306.6 | 192.4 | 0 | | 2988.8 | 1143.5 | 12.8 |
| 8 | 256 | soft | 173.4 | 1649.9 | 268.9 | 278.6 | 166.3 | 0 | | 2991.6 | 1143.5 | 12.4 |

alignment（load 10.5 ms）。html 条目在 off 时跳过，不计入 diff。

| w | batch | align | 首句 | 热合计 | doc | ui | long | diff | chrF | 私有 | 峰值 | 释放后 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1024 | soft | 174.1 | 1306.7 | 215.7 | 328.3 | 296.2 | 0 | 59.05 | 395.2 | 295.9 | 7.0 |
| 1 | 1024 | off | 168.9 | 1440.9 | 513.0 | 319.5 | 294.2 | 0 | | 396.3 | 299.5 | 8.4 |
| 4 | 1024 | soft | 173.1 | 1501.4 | 253.8 | 304.8 | 140.6 | 0 | | 1511.0 | 637.0 | 12.8 |
| 4 | 1024 | off | 172.7 | 1451.6 | 255.2 | 287.6 | 141.9 | 0 | | 1510.5 | 638.4 | 10.7 |

观察（对比用第二次，同一次跑完，数更齐。第三次 w=1 soft 的 screen-doc 215.7、热合计 1306.7 比另外两次同样配置的 516–584 / 1625–1630 低一截，当偶然快的一次，不拿来比）：

- 单句热合计不随 worker 下降，大约 1560–1690 ms。一条只进一个 worker。
- 整屏才吃到多 worker。screen-doc 最快是 8×1024 的 267.2 ms（1 worker 约 516–584）。screen-ui 最快是 8×256 的 278.6 ms。screen-long 最快是 4×1024 的 141.4 ms；8 worker 反而回到 166–192。screen-long 是 long-1 按句号拆成 5 句。
- 内存：首句之后私有内存都在约 393–401 MB，跟 worker 数无关（图是懒建的，第一条只叫醒一个 worker）。整屏跑完后私有内存大约是 394 / 769 / 1511 / 2990 MB，对应 1/2/4/8 个 worker，多一个大约多 370 MB。`Drop` 之后私有内存回到 7–17 MB，模型内存还回去了。峰值工作集是进程累计的，只升不降，跨组合不能当成这一组自己的峰值。
- 译文：成功的组合 `diff_from_first` 全是 0。worker 数、1024 对 256、alignment soft 对 off，后处理之后的非 html 文本都没变。64 和 16 没译成。
- 64/16 的原因：随模型的 `max-length-break: 128`、`max-length-factor: 2.0`，bucket 长度是 257，`bucket.size()-1 > mini-batch-words` 即 256 大于 batch 就拒绝。256 正好过，64 和 16 过不了。override 只写了任务要求的 `mini-batch-words` 和 `alignment`，没有改 break。
- chrF 只算了每份 JSON 的第一组，三次都是 59.05。质量表在对应的 md 里。明显翻错的：
  - doc-2（36.09）：differentiable binarization 成了「可区分的二进制网络」；emits one character per time step 成了「每次发布一个字符」。标点后处理是对的（括号变全角，句号后的空格去掉了）。
  - doc-6（36.62）：allocated lazily 成了「内存被懒洋洋地分配」。
  - long-1（41.80）：translate 成了「转换」；systems 成了「段落」（「许多段落现在完全在用户的设备上运行」）；keeps private documents private 成了「将私人文件保密」；models that fit in a few dozen MB 成了「小模型可容纳几十兆字节」；rate limits 成了「费率限制」。
  - html-1（51.52）：后处理前就是 `<b></b>单击“保存”以保留您的更改。`，标签是空的，被挪到句首。html-2 同样是 `<i></i><b></b>` 堆在句首。Google 对照里标签还包着词。这是模型/HTML 还原的结果，后处理没动标签。smoke 只数标签个数，所以仍然通过。
  - doc-1（56.27）：desktop duplication 成了「桌面重复」。

## 验收标准逐条核对

- 标准 1：满足，带一个碰撞警告。`cargo build --all-targets` 重跑后 Finished。`cargo clippy --all-targets` 退出码 0，mt 无警告；ocr/translay 的 `chunks_exact` 警告是原有的，按任务没改那两个 crate。`cargo fmt --all -- --check` 通过。
- 标准 2：满足。`cargo test -p mt --release` 11 passed，含任务点名的后处理用例（DBNet 那句、`问题? 发送邮件`、`版本 0.1.0`、Ryzen、`参见第4.2节`、`现在是下午3点半,不是吗?`、`保存 不要保存 取消`、纯英文、空串）。
- 标准 3：满足。`git diff` 对 cpp/、build-bergamot.ps1、crates/ocr、crates/translay、en.json 没有本次改动。
- 标准 4：满足。三条 bench 都跑完。JSON 和质量表在 `.delegate/tmp/`。上面的表来自这三份 JSON。
- 标准 5：满足。mt 的 dependencies 只有 windows；serde_json 只在 dev-dependencies。没有别的第三方库。

## 问题和不确定的地方

- C++ 接口问题，没有改 cpp。复现：workers=2，进程里还没译过任何句子，第一次 `tb_translate` 就提交 3 个英文句子，进程 `0xc0000005`，死在 `tb_translate` 里面。同样 3 句、workers=1，成功。先单独译 1 句，再译这 3 句，成功。第一次只提交 1 段（这段里可以有两句），也成功。所以 smoke 在进断言前先译一次 `["Hello"]`；bench 的第一条是 doc-1（一段），量的就是这次冷启动，没有额外热身。多 worker 的图是第一次用到才建的，第一次就同时建多个会崩。
- HTML：标签个数对，位置不对，空标签在句首。见上面 html-1。没改 C++。
- 缺 config 时测试能拿到非空错误，但 DLL 会往 stderr 打 marian 的调用栈（`You need to provide at least one model file`）。测试仍然通过。
- `cargo build --all-targets` 会警告 ocr 和 mt 的 example 都叫 `bench`，输出抢同一个 `bench.exe`。并发链接时可能 LNK1104，重跑能过。任务要求 `--example bench`，ocr 又不能改，所以名字没动。
- 峰值工作集跨组合只升不降，看「这一组占多少」用结束时的私有内存。

---

## Claude 验收（2026-12-16）

Grok 交付的 `crates/mt`（加载 DLL、`fix_zh_punct`、冒烟测试、测速程序、Google 参考译文）逐行看过，接口和任务单一致，测量也已重跑。Grok 发现的崩溃（多个翻译线程第一次翻译时同时建计算图）很有价值。

Claude 修改的：
- 崩溃的根治放在 DLL 里：`tb_engine_new` 按顺序预热每个翻译线程，`TB_ABI_VERSION` 改成 2；去掉测试里的绕过办法，加冷启动测试（4 线程、首次就传多段）。
- DLL 自己用宽字符路径读配置和模型文件（上游只认 ASCII 路径，中文路径会报找不到模型），加测试 `non_ascii_model_dir`。
- 一个进程同一时刻只能有一个引擎（上游的全局日志器同名），DLL 提前检查并报错，加测试 `only_one_engine_at_a_time`。
- 测速程序改名 `mtbench`（和 ocr 的 `bench` 重名，并发链接会抢同一个 exe）；默认关掉节能调度（不关会跑在小核上，慢 2.5 倍以上），`--eco` 保留系统默认。
- 去掉 `lib.rs` 里的调试输出；新版 clippy 的 `chunks_exact` 警告顺手修掉（ocr、translay 里的老代码）。
- 写了 `crates/mt/README.md`。

结论和数据见 `research/RESEARCH.md` 第 4 节。上面"命令"一节里的 `--example bench` 现在是 `--example mtbench`。
