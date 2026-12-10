# 第三方依赖

Sugar 源码使用 GPL-3.0-only。外部依赖和资源保留各自的许可证及版权声明。Rust 依赖和版本以 `Cargo.lock` 为准，Windows 构建可用 `cargo metadata --offline --locked --format-version 1 --filter-platform x86_64-pc-windows-gnu` 核对所用版本和上游许可。准备二进制分发时，还需按实际链接和随包文件补齐相应声明。

| 组件 | 来源与分发条件 |
| --- | --- |
| PP-OCRv5 Mobile 检测、识别 ONNX | PaddlePaddle 官方模型页标记 Apache-2.0。检测和识别的版本及 SHA-256 见 [模型来源清单](docs/ocr-model-sources.json)。随包分发应保留许可证、版权声明和适用 NOTICE。 |
| PP-OCR 字符字典 | `ppocr_keys_v1.txt` 是从同一识别模型配置 `PostProcess.character_dict` 导出的字符序列。分发时注明上游和转换步骤，随模型保留适用 Apache-2.0 声明。 |
| ONNX Runtime 1.20.1 CPU | Microsoft 官方 wheel 中的 `onnxruntime.dll`。分发时附该 wheel 的 `LICENSE` 和 `ThirdPartyNotices.txt`。 |
| DirectML 与 WebView2 Loader | 以最终选定的 Microsoft SDK 或再分发包的条款、版本和文件清单为准。现有玩家 ZIP 里的本地 DLL 仍需完成逐文件来源核对。 |
| MuMu、ADB、WebView2 Runtime | 由本机安装或各自上游提供。Sugar 提供适配和配置接口。 |

来源：[PaddlePaddle 检测模型](https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/tree/df0bd9dee2bc627e80a2a1798ccab35a332e22d6) · [PaddlePaddle 识别模型](https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_rec_onnx) · [ONNX Runtime 1.20.1](https://github.com/microsoft/onnxruntime/blob/v1.20.1/LICENSE) · [Microsoft DirectML 再分发](https://learn.microsoft.com/windows/ai/directml/dml-version-history) · [Microsoft WebView2 部署](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)
