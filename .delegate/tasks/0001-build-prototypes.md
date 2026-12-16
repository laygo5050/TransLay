# 0001 原型一键编译脚本

这是试跑任务，用来检验委托流程，活本身很小。

## 目标

在 `research/prototypes/` 下新建 `build.cmd`，一条命令编译三个 C++ 原型，产物统一放进 `research/prototypes/out/`。

## 背景

- 原型说明和各文件的编译命令见 `research/RESEARCH.md` 末尾的"原型代码说明"：
  - `proto.cpp`（依赖 `common.h`）、`measure.cpp`：`cl /O2 /EHsc /std:c++17 <文件>`
  - `hooktest.cpp`：`cl /O2 <文件>`
- MSVC 在 `D:\VS\BuildTools`，编译前要先运行 `D:\VS\BuildTools\VC\Auxiliary\Build\vcvars64.bat`。

## 要做的事

1. 新建 `research/prototypes/build.cmd`：
   - 如果当前环境里找不到 `cl`，就先调用上面的 vcvars64.bat；找得到就不再调用。
   - 不管从哪个目录运行，都能正确找到源文件（用脚本自身所在目录定位）。
   - 用上面列出的参数编译三个文件，exe、obj 等全部产物都放进 `research/prototypes/out/`，目录不存在就创建。源码目录里不能留下任何编译产物。
   - 任何一个文件编译失败，要打印是哪个文件失败，并以非 0 退出码结束；全部成功则退出码为 0。
   - 连续运行两次都要成功。
2. 在 `research/RESEARCH.md` 的"原型代码说明"那张表下面加一句话，说明可以用 `build.cmd` 一键编译、产物在 `out/` 里。除了这一句，不要改 RESEARCH.md 的其他内容。

## 不要做

- 不要运行编译出来的任何 exe：proto 会弹出全屏遮罩，measure 会模拟按键，hooktest 会截获键盘。
- 不要修改任何 .cpp / .h / .mjs 源文件。如果不改源码就编译不过，停下来写进报告。

## 验收标准

1. 在项目根目录运行 `cmd /c research\prototypes\build.cmd`，退出码为 0，`research/prototypes/out/` 里有 `proto.exe`、`measure.exe`、`hooktest.exe`。
2. 再运行一次，仍然成功。
3. 编译后 `research/prototypes/` 目录本身没有新增 .obj / .exe 文件。
4. 除了 `build.cmd` 和 RESEARCH.md 里新加的那一句，没有其他文件被改动。

## 报告

写到 `.delegate/reports/0001-build-prototypes.md`，格式见 `.delegate/RULES.md`。
