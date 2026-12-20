# 友纪战力巡查终端（Sugar）

Windows x64 免费开源桌面端（`GPL-3.0-only`）。优先让国服玩家按自己的设置连续刷档、稳妥留档、清晰复盘；评价改动看实际选对了什么、卡了多久、是否需要接管、最后留下了什么。

## 硬边界
- **范围与授权**：默认聚焦国服普通刷档（战斗、独立出击、AScript 和云服务按任务范围处理）。只读复审不改源码和玩家数据、不操作游戏；开发按约定批次推进到复审点。安装覆盖、真实 PushPlus 推送、远端 `git push` 和公开发布各按显式授权执行，已有授权不重复询问。
- **离线与隐私**　默认本地运行，对外通信默认关闭，发送前最小化并脱敏路径、用户名及设备标识，网络失败不得阻塞刷档或启停。PushPlus Token 用 Windows DPAPI 加密保存，禁止写入日志、诊断导出或测试报告。
- **提交与分发**　凭据、玩家配置、存档、统计、日志、诊断截图和私有素材不得提交或随包分发。源码仓库不提交 `runtime-data.zip` 和模型二进制。公开便携包仅纳入经审计的运行资源、模型、依赖及许可说明。
- **Git 与现场**　按可独立回退的问题拆分提交，只暂存自己核对过的改动块，提交前检查 `git diff --cached`。禁用 `git add .` 和 `git add -A`，保留他人工作。同一版本号可能对应不同补丁，核对实际工作区与基线提交。桌面联调用 `SUGAR_DESKTOP_DATA` 隔离数据，保护玩家现场和存档。

## 核心命令与入口
- 桌面完整测试与构建：`./tools/tauri-gnu-cargo.ps1`（构建依赖与参数见 [README.md](README.md)）
- 定向单测示例：`cargo test --offline --locked -p sugar-core --lib shop`（核对实际命中数）
- 公开便携包唯一入口：`python tools/public_portable.py`（核对清单与许可见 [ASSET-PROVENANCE.md](ASSET-PROVENANCE.md)，禁止直接打包玩家目录）
- 国服原图连续回放：见 [docs/offline-game.md](docs/offline-game.md)

## 按需查阅（不要在无关任务预读）
- 凡涉及核心业务行为的开发或复审，无论改动位于哪个模块，均查阅 [核心业务规则](crates/sugar-core/AGENTS.md)。
- 执行独立复审、最终候选验收、实机多局实跑或发布说明核对时，查阅 [验收指南](docs/acceptance.md)。

## 工程原则
- 视觉事实由 `crates/sugar-vision` / `crates/sugar-ocr-onnx` 提供，优先局部结构、明暗与固定字形，按需裁图并复用结果；调容差对照相邻页、灰态和遮挡。
- 排查卡点先沿 `crates/sugar-core/src/round/frame.rs`、`dispatch.rs`、`engine.rs` 查否决与状态释放；做减法优先于叠加新状态、门禁、等待、OCR 或依赖。
- 按改动影响选验证粒度，条件未变复用有效证据；如实区分单帧原图、连续回放、模拟注入和实机实跑，未核实的结果直说未核实。
