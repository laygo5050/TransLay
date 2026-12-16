# 0005 报告（Claude 验收记录）

状态：Grok 写完代码后连不上 Cursor 服务器，没有跑测量也没写报告。代码由 Claude 验收、修改，测量由 Claude 完成。

## Grok 交付的
- `crates/ocr/src/`（det、rec、resize、eval、error、lib）、`examples/bench.rs`、`examples/winocr.rs`、`examples/common/`、`tests/testdata.rs`。
- 编译通过，17 个单元测试通过；接口和任务单一致。

## Claude 修改的
- 识别输入右侧补边从 -1（黑）改成 0（和 PaddleOCR 一样）。
- 新增参数：`arena`、`mem_pattern`、`rec_min_width`；bench 加 `--rec-batch`、`--no-arena`、`--no-mem-pattern`、`--rec-min-width`。
- 默认参数按实测改成 8 线程、每批 1 行、关掉 memory pattern。
- 集成测试改成跑全部测试图（两栏阅读顺序有歧义的 fullscreen-ui-1x 除外），每张 CER ≤ 2%；单行图改走正常流程（直接识别整张图会认错）。
- 测试图加了 100% 缩放的整屏编辑器截图 `fullscreen-ui-1x`。

## 结论
见 `research/RESEARCH.md` 第 3 节。
