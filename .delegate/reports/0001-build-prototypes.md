# 0001 报告

状态：完成

## 改动
- research/prototypes/build.cmd：新建。按文档里的参数编译 proto.cpp、measure.cpp、hooktest.cpp，exe 和 obj 写入 out/；环境里没有 cl 才调用 vcvars64.bat。
- research/RESEARCH.md：修改。在「原型代码说明」表格下加了一句，说明可以用 build.cmd 一键编译、产物在 out/。

## 运行过的命令和结果
- 在项目根目录执行 `cmd /c research\prototypes\build.cmd` → 成功，退出码 0。当时没有 cl，脚本调用了 vcvars64.bat（它先报找不到 vswhere.exe，随后仍打印 Environment initialized for: 'x64'），三个文件都编过。
- 再执行一次同样的命令 → 成功，退出码 0。
- 先调用 vcvars64.bat 再跑脚本 → 成功，退出码 0，输出里没有「未找到 cl」，没有再次调用 vcvars64.bat。
- `research/prototypes/` 根目录没有 .obj / .exe / .pdb / .ilk。`out/` 里有 proto.exe、measure.exe、hooktest.exe 及对应的 .obj。
- `git diff -- research/RESEARCH.md` → 只多了那一句。`git status` 里新出现的未跟踪文件只有 build.cmd。

## 验收标准逐条核对
- 标准 1：满足。项目根目录运行脚本退出码为 0，out/ 里有三个 exe。
- 标准 2：满足。第二次运行退出码仍为 0。
- 标准 3：满足。prototypes 目录本身没有新增 .obj / .exe。
- 标准 4：满足。除 build.cmd 和 RESEARCH.md 里那一句外，没有改动其他文件。

## 问题和不确定的地方
- vcvars64.bat 会先报 `'vswhere.exe' is not recognized`，然后仍完成 x64 环境初始化，编译不受影响。
