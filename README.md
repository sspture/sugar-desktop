# Sugar · 友纪战力巡查终端

**Windows x64 · 官方版本永久免费 · [GPL-3.0 源码](LICENSE)**

[构建与离线测试](#构建与离线测试) · [本地依赖](#本地依赖) · [问题反馈](#问题反馈) · [版本更新说明](版本更新说明.txt)

## 构建与离线测试

构建需要 Windows x64、Rustup 和 Windows GNU 资源工具。桌面程序运行时使用系统 Edge WebView2 Runtime。Rust 工具链由 `rust-toolchain.toml` 指定，前端是静态 HTML、CSS 和 JavaScript。

将已安装的 MinGW-w64 工具目录加入 PATH，或将 `SUGAR_GNU_RESOURCE_TOOLS` 指向含 `windres.exe` 的目录。首次准备依赖时运行 `cargo fetch --locked`。依赖准备完成后，在 PowerShell 中运行：

```powershell
& ./tools/tauri-gnu-cargo.ps1 test --workspace --all-targets --offline --locked
& ./tools/tauri-gnu-cargo.ps1 build --release --offline --locked -p sugar-desktop
```

桌面程序输出到 `target/release/sugar-desktop.exe`。运行开发构建时，可以用 `SUGAR_DESKTOP_DATA` 指定独立的数据目录，用 `SUGAR_DESKTOP_ACCEPTANCE=1` 启用只读验收模式。MuMu IPC 库和 ADB 由本机安装提供。

每次更新，在 `版本更新说明.txt` 顶部加上版本、日期和玩家能感受到的功能变化与修复，保留历史记录。将同一文件放到本地测试版和便携包内可执行文件的同级，核对第一条版本与 `release.json` 一致。

## 本地依赖

本仓库提供源码和离线测试。完整构建需要获得授权的本地资料。把 `runtime-data.zip` 放在程序同级的 `resources/`，或在「设置」中选择其路径。编译前，把 `SUGAR_LOCAL_CATALOGS` 指向包含以下文件的绝对路径。

- `patterns.json`
- `event-text-orders.json`
- `item-ocr-text.json`
- `power_receipts.json`
- `treasury-prompt-v3-111.json`
- `mask-ocr-patterns.json`（格式为 `[[名称, 正则], ...]`）
- `settings-catalog.json`

合成测试无须准备这些文件。公开范围、来源和许可见 [资源审计](ASSET-PROVENANCE.md)、[第三方依赖](THIRD-PARTY.md) 和 [内置 OCR 校验清单](docs/portable-ocr-models.json)和[原 PP-OCRv5 来源清单](docs/ocr-model-sources.json)。

## 问题反馈

请附上版本号、运行环境和复现步骤。诊断文件如含个人信息，可先处理后再分享。
