# Sugar · 友纪战力巡查终端

Sugar 是一个面向 Windows x64 的独立桌面项目。它包含画面识别、规则引擎、模拟器适配、天使导航、自动诊断和本地 OCR。**Sugar 官方版本的下载、使用与更新永久免费。** 源码以 [GNU GPL-3.0-only](LICENSE) 发布。

当前目录是源码和离线测试副本。合成回放可以直接测试引擎、输入时序和诊断。游戏识别需要另行提供已获准使用的本地资源与识别资料。第三方资料来源和公开范围见 [资源审计](ASSET-PROVENANCE.md) 及 [第三方依赖](THIRD-PARTY.md)。

## 构建与离线测试

构建需要 Windows x64、Rustup、Python 3 和 Windows GNU 资源工具。桌面程序运行时使用系统 Edge WebView2 Runtime。Rust 工具链由 `rust-toolchain.toml` 指定，前端是静态 HTML、CSS 和 JavaScript。首次构建时，使用仓库内的脚本生成本地 S 字标。

将已安装的 MinGW-w64 工具目录加入 PATH，或将 `SUGAR_GNU_RESOURCE_TOOLS` 指向含 `windres.exe` 的目录。首次准备依赖时运行 `cargo fetch --locked`。依赖准备完成后，在 PowerShell 中运行：

```powershell
python -B tools/make_source_icon.py
& ./tools/tauri-gnu-cargo.ps1 test --workspace --all-targets --offline --locked
& ./tools/tauri-gnu-cargo.ps1 build --release --offline --locked -p sugar-desktop
```

桌面程序输出到 `target/release/sugar-desktop.exe`。运行开发构建时，可以用 `SUGAR_DESKTOP_DATA` 指定独立的数据目录，用 `SUGAR_DESKTOP_ACCEPTANCE=1` 启用只读验收模式。MuMu IPC 库和 ADB 由本机安装提供。

## 本地识别资料

在「设置」中选择已有的、获准使用的 `runtime-data.zip`，也可将它放在程序同级的 `resources/`。运行资源经过现有结构校验。完整识别构建还需要设置环境变量 `SUGAR_LOCAL_CATALOGS`，指向包含以下同名文件的本地绝对目录，然后重新编译：

| 文件 | 用途 |
| --- | --- |
| `patterns.json` | 页面和按钮补充图色模板 |
| `event-text-orders.json` | 已核实的事件选项顺序 |
| `item-ocr-text.json` | 卡名、效果文案和字符归一化 |
| `power_receipts.json` | 面具回执字形 |
| `treasury-prompt-v3-111.json` | 宝库提示备用模板 |
| `mask-ocr-patterns.json` | 回执效果匹配列表，格式为 `[[名称, 正则], ...]` |
| `settings-catalog.json` | 运行参数分类和赛季词条说明 |

不设置这个变量时，构建使用空资料占位。识别器在缺少关键模板时会说明缺项并停止初始化。合成测试无须准备这些文件。设置项依赖运行资源的完整模式和实机识别要在本地资料齐全后单独验证。

OCR 是可选项。本地 PP-OCRv5 Mobile 的来源和哈希见 [模型来源清单](docs/ocr-model-sources.json)。模型与 DLL 可以从有权提供的上游单独获取，应用保留原有 SHA-256 校验。

## 反馈

公开反馈可提供版本号、复现步骤、场景和诊断包的简短摘要。主控台「诊断记录」支持预览和导出。带原图的诊断文件在检查画面和个人信息后，可单独提供给维护者。
