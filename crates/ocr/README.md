# ocr

PP-OCRv5 mobile 文字识别（检测 + 识别），用 ONNX Runtime 跑。

## 模型

模型文件不进仓库，放在 `models/ppocrv5/`：

| 文件 | 来源 | SHA-256 |
|---|---|---|
| `det.onnx` | `PP-OCRv5_mobile_det_onnx_infer.tar` 里的 `inference.onnx`，4.8MB | `a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d` |
| `rec.onnx` | `PP-OCRv5_mobile_rec_onnx_infer.tar` 里的 `inference.onnx`，16.5MB | `da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092` |
| `dict.txt` | 用 `scripts/dict.mjs` 从识别模型的 `inference.yml` 里取出，18383 行 | `d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b` |

两个 tar 包是 PaddleX 官方的推理模型，下载地址 `https://paddle-model-ecology.bj.bcebos.com/paddlex/official_inference_model/paddle3.0.0/PP-OCRv5_mobile_{det,rec}_onnx_infer.tar`，许可证 Apache-2.0。`D:\Code\MiniTranslate\ocr\` 里有同样的两个包。

```powershell
node crates/ocr/scripts/dict.mjs <解压出的 rec 目录>/inference.yml models/ppocrv5/dict.txt
```

## ONNX Runtime

`ort` 2.0.0-rc.15 在构建时从 `cdn.pyke.io` 下载预编译的 ONNX Runtime 1.31 静态库（带 DirectML，按 SHA-256 校验），缓存在 `%LOCALAPPDATA%\ort.pyke.io`。链进去之后 exe 增加约 22MB，而且会：

- 直接导入 `DirectML.dll` 和 `d3d12.dll`。Windows 10 1903 起系统自带（本机 System32 里是 1.15.6）；构建时还会往 `target/` 里复制一份 1.15.4（17.7MB）。这个 crate 的 `directml` feature 默认关，但 ort-sys 对 Windows 预编译库无条件链接 DirectML，所以导入去不掉；`crates/translay/build.rs` 把这两个 DLL 改成延迟加载，只用 CPU 时进程里不会出现它们。
- 依赖 VC++ 运行库的 `MSVCP140.dll`、`VCRUNTIME140_1.dll`。发布时要和 exe 放在一起，或者要求用户装 VC++ 运行库。

## 测试图

`testdata/` 里是 10 张测试图和标准答案，用 `node crates/ocr/testdata/gen.mjs` 通过 Edge 无头模式生成（带 ClearType 彩边，接近真实截图）。前 4 张和 MiniTranslate `docs/OCR-BENCHMARK.md` 的用例相同。
