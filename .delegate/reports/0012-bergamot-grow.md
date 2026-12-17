# 0012 报告

状态：完成

选中步长 **1MB**。1 个线程结束时私有提交从约 395MB 降到约 164MB。首句和总耗时（两遍均值）都比基线快。32 条译文的 `text` 和 `raw` 与基线逐字相同。`deps/bin/translay_bergamot.dll` 是默认 1MB 再编出来的那份。

## 改动
- `tools/build-bergamot.ps1`：修改。加 `-GrowMB`（默认 1）。检出和子模块更新之后、CMake 之前，把非 WASM 的 `GROW` 改成 `<GrowMB> * MBYTE; // TransLay patch`，`reserve()` 日志改成 `mult * (GROW / MBYTE)`。原版和已打过补丁（任意 MB）都能处理；对不上就退出。内容没变就不写文件。Ninja 的头文件依赖是空的（见文末），补丁内容变了就删掉内联了 `GROW` 的 93 个 obj（marian、bergamot-translator、translay_bergamot），让 Ninja 重编这些文件。
- `crates/mt/README.md`：修改。构建一节补了一段补丁说明；`workers` 那条原来写的 128MB / 约 370MB 改成现在的实测，避免和这段矛盾。
- `deps/bin/translay_bergamot.dll`（及同目录 pdb）：脚本重新生成，不进 git。
- `deps/translations/.../tensor_allocator.h`：脚本打上的补丁，不进 git。WASM 那行仍是 `GROW = MBYTE`。

## 运行过的命令和结果
- 基线两遍（改脚本之前，当时的 DLL）`cargo run -p mt --release --example mtbench -- --workers 1 --runs 3 --out .delegate/tmp/0012-base-1.json`，第二遍 `-2.json` → 成功。同一 `--out` 会覆盖，所以两遍分开存。
- `powershell -File tools\build-bergamot.ps1 -GrowMB 1|4|16|32` → 都成功。每次 `patched ... GROW = N MB`，`removed 93 object files`，`[96/96] Linking ... translay_bergamot.dll`。单次大约 1.5 分钟。
- 每个步长 mtbench 两遍，输出 `.delegate/tmp/0012-grow<n>-1.json` 和 `-2.json` → 成功。
- 选定后把默认改成 1，再跑不带参数的 `build-bergamot.ps1` → 成功，32MB 改回 1MB 并重链接。
- 紧接着再跑一次不带参数 → 成功：`already has GROW = 1 MB`，`ninja: no work to do.`，没有删 obj。
- `cargo test -p mt --release` → 成功。单元测试 3 通过，smoke 11 通过。

译文比较：读每个 JSON 的 `combos[0].cases`，按 id 用区分大小写的字符串比较 `text` 和 `raw`，对照 `0012-base-1.json`。基线第二遍和 1/4/16/32 的各两遍，32 条全部相同（0 处差异）。平均 chrF 都是 59.05。

内存：私有提交是结束时的 `PrivateUsage`（`memory_mb.end.private`）。mtbench 不读 `PeakPagefileUsage`；新建后、首次翻译后、结束三次采样里私有值只升不降，所以峰值提交等于结束时的私有提交。峰值工作集是 `memory_mb.end.peak_working_set`。首句是 `first_ms`（doc-1）。总耗时是 `hot_median_sum_ms`（各用例热运行中位数之和）。中位数是这 32 个热中位数的中位数。

| 步长 | 遍 | 私有提交 MB | 峰值提交 MB | 峰值工作集 MB | 首句 ms | 总耗时 ms | 热耗时中位数 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| 128 基线 | 1 | 395.1 | 395.1 | 296.4 | 60.5 | 777.1 | 19.4 |
| 128 基线 | 2 | 394.4 | 394.4 | 296.0 | 38.0 | 704.6 | 17.8 |
| 1 | 1 | 164.2 | 164.2 | 295.9 | 35.1 | 675.0 | 17.5 |
| 1 | 2 | 164.0 | 164.0 | 295.7 | 39.4 | 665.4 | 17.3 |
| 4 | 1 | 170.5 | 170.5 | 296.0 | 35.7 | 700.7 | 17.8 |
| 4 | 2 | 170.5 | 170.5 | 295.7 | 42.3 | 745.8 | 18.7 |
| 16 | 1 | 169.9 | 169.9 | 295.8 | 41.2 | 684.4 | 17.7 |
| 16 | 2 | 169.9 | 169.9 | 295.8 | 37.9 | 709.0 | 18.4 |
| 32 | 1 | 203.6 | 203.6 | 295.7 | 34.4 | 674.2 | 17.3 |
| 32 | 2 | 202.6 | 202.6 | 295.7 | 39.0 | 679.7 | 17.5 |

新建后的私有提交（还没跑完全部用例）：基线 392.9 / 391.8，1MB 154.8 / 154.1，4MB 160.2 / 161.2，16MB 168.5 / 168.5，32MB 200.6 / 200.2。结束时工作集都在 170–174MB。

速度按两遍均值对基线两遍均值。基线首句 49.3ms、总耗时 740.9ms，慢 5% 的线是 51.7ms 和 777.9ms。四个步长的均值都在这条线下面（都更快）。1MB 均值首句 37.3ms、总耗时 670.2ms。基线第一遍偏慢（刚编完 mtbench），拿 1MB 较慢的那一遍对基线较快的那一遍：首句 39.4 / 38.0 = +3.7%，总耗时 675 对 705，仍然更快。

1MB 结束私有稳定在 164.0–164.2，比 4MB / 16MB 的 170 低大约 6MB，不是噪声，所以不取更大的步长。

## 验收标准逐条核对
- 标准 1：满足。上表有基线和 1/4/16/32，每档两遍。
- 标准 2：满足。选 1MB。提交从约 395MB 降到约 164MB。速度不超过基线的 105%。译文与基线逐字相同。
- 标准 3：满足。`cargo test -p mt --release`，3 + 11 通过。
- 标准 4：满足。同一 GrowMB 再跑不改文件；不带参数的第二次运行 `ninja: no work to do`。坏掉的 GROW 行会退出（`expected exactly one non-WASM GROW line ... found 0`）。脚本字节全是 ASCII，CRLF，无 BOM。
- 标准 5：满足。`crates/mt/README.md` 写了改什么、为什么、默认 1MB 和实测数字。
- 标准 6：我改的跟踪文件只有 `tools/build-bergamot.ps1` 和 `crates/mt/README.md`。工作区里还有任务 0011 等其它未提交改动（`crates/ocr`、`crates/translay`、`docs/`、`research/RESEARCH.md` 等），不是这次动的。

## 问题和不确定的地方
- 这个构建树里 Ninja 的 msvc 依赖条数是 0（`rules.ninja` 里的 showIncludes 前缀和实际 `cl` 输出对不齐；脚本虽设了 `VSLANG=1033`，编译器仍打中文「注意: 包含文件」）。只改头文件会 `ninja: no work to do`，DLL 还是旧的。所以补丁内容变化时脚本删掉那 93 个 obj。幂等运行不删，因此不会重编译。
- 峰值工作集四档都约 296MB，没有跟着步长下降。降的是提交。
- `vcvars64.bat` 会打一行 `'vswhere.exe' is not recognized`，随后脚本自己仍找得到 cl/cmake/ninja，构建是成功的。原来的脚本就这样。
