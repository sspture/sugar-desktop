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

### Windows 公开便携包

在干净的工作区完成 release 构建后，用 Python 3.11 或更高版本运行以下命令。第一个路径指向已审核的 0.2.18 公开包，第二个路径必须是新目录。

```powershell
python -m unittest discover -s tools -p test_public_portable.py
python tools/public_portable.py ./kits/Sugar-v0.2.18-win-x64.zip target/public-candidate --runtime ./cn/runtime-data.zip
```

公开包统一通过此入口生成。脚本核对来源包、程序提交、累计说明、模型、内层文件清单和资源摘要，再复查成包内容。运行资源或依赖有变更时先独立复核新清单。不要从测试包、本机安装目录或 Oracle 测试数据直接打包。输出仅供本地复审，不自动上传。

GitHub 使用上面的默认构建，公开包省略游戏角色头像和装备图标。本地测试版和群便携版构建时追加 `--features catalog-art --target-dir target/catalog-art`，以独立目录保存有图版。程序从 EXE 同级的 `resources/ui-preview/` 读取 `character.json`、`weapon.json`、`armor.json`、`accessory.json` 和 `rarity.json`。群便携版随包加入素材前，按 [资源审计](ASSET-PROVENANCE.md) 核对素材的分发范围。

## 本地依赖

桌面版只使用国服资料。旧配置中的识别语言会自动转为简体，刷取参数保留。完整构建需要获得授权的本地资料。用同一次生成的八份目录文件和运行资源构建，旧的双服资源仅作历史对照。

如需从本地资料重新生成，依次提供已审核的干净运行资源、源目录、解包后的国服快照目录和单独的输出目录。脚本会核对来源，按游戏 ID 更新文字，并输出可核对的 `cn-inputs.json`。生成文件不入库。

```powershell
python tools/cn_runtime.py ./kits/runtime-data.zip ./catalogs ./snapshot/zh-CN ./cn
$env:SUGAR_LOCAL_CATALOGS = (Resolve-Path ./cn/catalogs).Path
```

生成新版国服事件资源时，使用上一步的审计归档、国服分类数据库和对应国服原始快照。脚本补齐事件装备来源和「记忆之末」的缺失阶段，并更新婚戒路线配置。请先创建独立输出目录。

```powershell
New-Item -ItemType Directory -Path ./eq
python tools/cn_event_rewards.py ./cn/runtime-data.zip ./snapshot/分类数据库 ./snapshot/zh-CN ./eq/runtime-data.zip
```

把 `runtime-data.zip` 放在程序同级的 `resources/`，或在「设置」中选择其路径。编译前，把 `SUGAR_LOCAL_CATALOGS` 指向包含以下文件的绝对路径。

- `patterns.json`
- `event-text-orders.json`
- `item-ocr-text.json`
- `power_receipts.json`
- `treasury-prompt-v3-111.json`
- `mask-ocr-patterns.json`（格式为 `[[名称, 正则], ...]`）
- `settings-catalog.json`
- `s4-reflections.json`

合成测试无须准备这些文件。公开范围、来源和许可见 [资源审计](ASSET-PROVENANCE.md)、[第三方依赖](THIRD-PARTY.md) 和 [内置 OCR 校验清单](docs/portable-ocr-models.json)和[原 PP-OCRv5 来源清单](docs/ocr-model-sources.json)。

## 问题反馈

请附上版本号、运行环境和复现步骤。诊断文件如含个人信息，可先处理后再分享。
