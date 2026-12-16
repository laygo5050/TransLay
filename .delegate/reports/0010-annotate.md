# 0010 报告

状态：完成

## 改动
- `crates/translay/src/annot.rs`：新建。六种标注、抗锯齿绘制、箭头几何、Shift 正方形、点去重、马赛克格子。
- `crates/translay/src/toolbar.rs`：修改。属性条（粗细三档、色块、马赛克不显示色块）、`Width` / `Color`、进程内记住上次选择；撤销不再有选中态，没有可撤销时 40% 透明。
- `crates/translay/src/board.rs`：修改。拖动画、捕获并裁剪坐标、十字 / I 形光标、文字输入和闪烁光标、撤销、合成。
- `crates/translay/src/overlay.rs`：修改。工具快捷键、`WM_CHAR` 转发、Esc / Ctrl+Enter、`WM_IME_STARTCOMPOSITION` 把候选位置放到光标处；选中工具就显示画布并锁选区。
- `crates/translay/src/app.rs`：修改。画布消息和双击（没选工具才复制）转给遮罩。
- `crates/translay/src/main.rs`：修改。`mod annot`。
- `crates/translay/Cargo.toml`：修改。加上 `Win32_UI_Input_Ime`。

## 运行过的命令和结果
- `cargo fmt --all -- --check` → 成功。
- `cargo clippy --all-targets --offline -- -D warnings` → 成功，没有警告。
- `cargo build --release -p translay --offline` → 成功（23s）。在这之前整工作区的 `cargo build --release --offline` 也成功过。
- `cargo test --release --workspace --offline` → 成功。mt 3+11，ocr 17+1，translay 46 通过、6 个 ignored，0 失败。
- `cargo test -p translay --release --offline -- --ignored toolbar_props annot_sheet` → 成功。`annot_sheet`、`toolbar_props` 都过。
- 单元测试：箭头尖端和底边、Shift 正方形、马赛克格子、相邻点去重，都在上面 46 个里。
- 起三次 `target\release\translay.exe`，`TRANSLAY_LOG` 指向 `.delegate\tmp\0010-ready-N.log`，3 秒后只结束这次启动的进程。`[app] ready in`：192.8ms、186.5ms、178.1ms。没有弹遮罩，没有模拟按键。

## 验收标准逐条核对
- 标准 1：满足。fmt、clippy（警告当错误）、release 构建、release 工作区测试都过了。
- 标准 2：按任务单实现，没有弹出遮罩。
  - 矩形、椭圆：两个角；Shift 用较长的一边做成正方形 / 圆。圆角连接。两向都小于 0.5 像素不落笔。
  - 箭头：圆头线身，实心三角形。长 `max(10, 线宽 * 4)`，底边宽是长的 0.8。线身只画到三角形底边中点，尖端在终点。拖动距离小于 4 像素不生成。线身比三角形还短时只画三角形，尖端仍在终点。
  - 画笔：去掉相邻重复点。一点是圆，两点是圆头直线，三点及以上一条路径，二次贝塞尔经过中点。圆头圆角连接。
  - 马赛克：笔宽 `格子 * 3`。覆盖到的 `格子×格子` 用底图（不是已画上的标注）平均色填充。
  - 文字：Microsoft YaHei UI，按字号和颜色，`\n` 换行。
  - 默认颜色 `#E53935`，默认粗细中档（线宽 4 像素那一档）。线宽 2/4/6 乘选区所在屏的缩放；字号 16/22/30、马赛克格子 8/12/18 不乘缩放。
  - 属性条：选中工具才出现。按钮栏在选区上方时属性条在按钮栏上方，否则在下方。间隔 6 DIP，左边对齐。白底、圆角 8、同样的阴影。三个 28×28 的圆点（直径 4/7/10 DIP），选中档 2 DIP 蓝色环 `#0A64D8`。分隔线后 8 个色块，18×18、圆角 4；白色块 1px `#D0D0D0` 边；选中环用色块颜色，白色和黄色用 `#0A64D8`。马赛克没有分隔线和色块。再点同一个工具取消选中。颜色和粗细记在进程内（主线程）。`ToolbarCmd::Width(u8)`、`Color(u32)`。
  - 画布：选中工具就显示（还没翻译时底图是原图），画布可见时选区锁定，和已翻译时一样。拖动中只重画缓存的底图位图加标注，不重建位图。按下 `SetCapture`，坐标裁进选区。绘图工具十字光标，文字工具 I 形。
  - 文字输入：点击开始，1px 光标每 500ms 闪一次。遮罩的 `WM_CHAR` 转给画布：退格删除，回车换行。Ctrl+Enter、点别处、换工具都会提交。输入中 Esc 只取消这段文字，不关遮罩。输入中 R/E/A/P/M/X 是字符，不是快捷键。`WM_IME_STARTCOMPOSITION` 里 `ImmSetCompositionWindow`（`CFS_POINT`）把组合窗口放在光标左上角。这一条没有在真实输入法里点过，任务单不允许弹遮罩。
  - 撤销：按钮和 Ctrl+Z 删最后一个已提交的标注。正在输入的文字先取消，不删上一个。没有可撤销时按钮 40% 不透明，点了没反应，也没有选中态。样张上量过：禁用时图标最深约 165，可用时约 31（灰底 232）。
  - 快捷键（遮罩有焦点、不在输入文字时）：R 矩形、E 椭圆、A 箭头、P 画笔、M 马赛克、X 文字，再按一次取消。
  - 翻译后切原文 / 译文只换底图，已提交的标注还在，画在底图上面。
  - `compose`：底图 + 已提交标注 + 正在输入的文字。不含光标，不含还没松手的拖动。复制和保存走它。
- 标准 3：满足。看过 `.delegate/tmp/annot-shapes.png`（八色矩形、椭圆、箭头，蓝笔、红点，两行中文加「大字」「小字」）、`annot-mosaic.png`（细条纹上两道格子，上面格子小、下面格子大）、`toolbar-props-w0/w1/w2/white/yellow/mosaic/text/above.png`。白点和白色块的灰边、黄块和白块的蓝环、马赛克只有三个圆点、属性条在按钮栏上方且左边对齐，都在。马赛克样张改用 3 像素色条，36 像素棋盘格里平均色和底图一样，看不出格子。
- 标准 4：满足。弹出遮罩（`Overlay::show`）不新建窗口、字体、渲染目标。画布窗口和两个光标在遮罩创建时就有；画布渲染目标仍是第一次显示才建；字体仍是按钮栏第一次排版才建。属性条画在原来的分层窗口上。

## 问题和不确定的地方
- 输入法只接到 `ImmSetCompositionWindow`，没有真的弹出候选框看位置。
- `compose` 带上了还没提交的文字（没有光标）。拖到一半的笔迹不带。
- 白色粗细圆点加了 1px `#D0D0D0` 描边，否则白底上看不见。马赛克的圆点用 `#1F1F1F`，不用记住的颜色。
- `WM_CHAR` 一次只收一个 UTF-16 单元，不拼代理对。
- 属性条贴着屏幕上沿时可能画出屏幕，没有再夹一次。
- 按住 Shift 要等下一次鼠标移动，预览才会变成正方形。

## Claude 验收

- 重跑：fmt、clippy `-D warnings`、`cargo test --release --workspace`（translay 46 通过、6 个 ignored）全部通过；重新生成 `annot-*`、`toolbar-props-*` 样张并看过：线条抗锯齿、箭头实心三角、属性条风格和按钮栏一致、选中态清楚。
- 报告里列的不确定点（输入法候选框位置、属性条贴屏幕上沿、代理对）留到实机试用看。
