# 0012 Bergamot 内存：把 marian 工作区的扩容步长从 128MB 改小

## 背景

RESEARCH 第 4 节实测：1 个翻译线程时提交内存约 395MB，实际物理内存只用约 170MB。原因在 marian 的 `TensorAllocator`：

`deps/translations/inference/marian-fork/src/tensors/tensor_allocator.h` 第 14–22 行：

```cpp
  const size_t CHUNK = 128;
  const size_t MBYTE = 1024 * 1024;
#if defined(WASM)
  const size_t GROW = MBYTE;
#else
  const size_t GROW = CHUNK * MBYTE;
#endif
```

原生版每次扩容都按 128MB 的整数倍申请，WASM 版是 1MB。`reserve()` 里还用 `mult * CHUNK` 打日志，说明它假定 GROW = CHUNK MB。

`deps/` 不进版本库，是 `tools/build-bergamot.ps1` 拉下来的上游源码。脚本每次都会 `checkout -f` 到固定提交，所以对上游源码的改动必须由脚本在 checkout 之后自动打上。

**目标：提交内存明显下降；翻译速度（首句和稳定后）变慢不超过 5%；译文和改动前逐字相同。**

## 涉及的文件（只改这些）

- `tools/build-bergamot.ps1`
- `crates/mt/README.md`（只补一段说明这个补丁）
- 构建产物 `deps/bin/translay_bergamot.dll`（脚本重新生成）
- 报告：`.delegate/reports/0012-bergamot-grow.md`

`crates/mt/src`、`crates/mt/cpp`、`crates/translay` 都不要改。

## 要做的事

### 1. 先记基线（改动前，必须先做）

用现在的 DLL 跑两遍：

```
cargo run -p mt --release --example mtbench -- --workers 1 --runs 3 --out .delegate/tmp/0012-base.json
```

参数名以 `crates/mt/examples/mtbench.rs` 的实际定义为准。记下私有提交、峰值提交、峰值工作集、首句耗时、全部用例的总耗时和中位数，并保存所有用例的译文（mtbench 有 `--out` 就用它，没有就在报告里说明你怎么保存的）。

### 2. 构建脚本自动打补丁

- `build-bergamot.ps1` 加参数 `-GrowMB <int>`，默认值用第 3 节选出来的数。
- 在 checkout 和子模块更新之后、CMake 配置之前，把 `tensor_allocator.h` 里**非 WASM 分支**的 `const size_t GROW = ...;` 这一行改成 `const size_t GROW = <GrowMB> * MBYTE; // TransLay patch`。
- `reserve()` 里那行日志 `mult * CHUNK` 跟着改成 `mult * <GrowMB>`（或改成按 GROW 计算 MB），保证日志数字正确。
- 必须幂等：原版和已经打过补丁（不管 GrowMB 是几）的文件都能正确处理。替换前后都检查：匹配不到预期的那一行就报错退出，不能悄悄跳过。
- WASM 分支不动，其他上游文件不动。
- 脚本只用 ASCII，CRLF 换行（RULES 第 8 条）。

### 3. 选步长

依次用 `-GrowMB 1`、`4`、`16`、`32` 构建并测。每次构建完跑和基线同样的 mtbench 命令两遍。

- 只改了一个头文件，Ninja 应该只重编译受影响的文件。单次构建允许跑到 30 分钟（这是 RULES 第 5 条的例外）。
- 每次构建前确认没有进程占用 `deps/bin/translay_bergamot.dll`。被占用就停下来写进报告，**不要结束任何进程**。

选择标准：首句耗时和总耗时都不比基线慢 5% 以上的前提下，取提交内存最低的那个。几个都差不多时取较大的步长（扩容次数少）。最后用选中的值再构建一次，留在 `deps/bin/`。

## 怎么测

```
powershell -NoProfile -ExecutionPolicy Bypass -File tools\build-bergamot.ps1 -GrowMB <n>
cargo test -p mt --release
cargo run -p mt --release --example mtbench -- --workers 1 --runs 3 --out .delegate/tmp/0012-grow<n>.json
```

- **译文一致性**：每个步长的全部译文都和基线逐条比较，必须完全相同。写清比较方法和结果。
- 脚本幂等：选定值之后不加任何参数再跑一次 `build-bergamot.ps1`，要能成功，并且不再重编译（或只做很少的工作）。

## 验收标准

1. 报告里有一张表：基线和 1/4/16/32 各自的私有提交、峰值提交、峰值工作集、首句耗时、总耗时（两遍都列）。
2. 选中的步长：提交内存明显低于基线，速度不慢 5% 以上，译文与基线逐字相同。
3. `cargo test -p mt --release` 通过。
4. `build-bergamot.ps1` 打补丁幂等；匹配不到时报错；只含 ASCII、CRLF 换行。
5. `crates/mt/README.md` 有一小段说明：改了什么、为什么改、选了几 MB、实测数字。
6. 只改了"涉及的文件"里列出的文件。
