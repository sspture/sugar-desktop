# 国服全量审计 · 第一批修复

2026-12-10。工作树基线 45203f90a7f6f0621c16cce539062a6f5b7b0e5b（0.2.2），变更留在 Sugar 开源工作区待复审。离线使用历史国服原图、已经校验的 PP-OCRv5 Mobile、回放/故障注入驱动及本地浏览器测试。模拟器与 AScript 未改动，未打包。

## 0.2.2 装备原图结果

以基线代码、正式 0.2.2 同资源 ZIP、本机当前保存的参数和 DirectML 跑 D:\友纪战力巡查终端\diagnostics\frame-1796899983794-0.png。LiveObserver 判为设备页面 EquipmentRecipient（36），subtype=0、rule-source:802，读出「时间调节器」、饰品槽、refine_ready=true。Round 两帧确认后在 250 ms 发出选择顶位 [807,215]；回放送达后，在 1000 ms 发出免费领取 [1130,669] 并等下一帧回执。单张原图不含旧版当时的配置和点击后画面，因此无法复现 0.2.1 的 617 帧历史停滞。

另在原图副本仅遮挡装备标题，保持提炼可见。原版在 6 秒回放内无退路，修复版约 2.75 秒提出已核实的提炼点 [1000,669]。未核实的提炼键不被点击，正式模式转受前台核验的返回，Debug 留证。

## 精确变更与红绿对照

| 条目 | 改动位置与行为 | 离线证据 |
|---|---|---|
| F01 天使导航 | crates/sugar-core/src/route_survey_runtime.rs:198、:509、:706；Round 释放无归属的展开地图；Engine 和 Runner 只在已核实地图上下文且前台为国服时发 Back。18 秒从开图前开始，补点不重置；NotSent 不耗发送预算，同一方向可再试。 | 规则红灯含关图锚长时失读及回执；两张真实分路/展开原图进入 LiveObserver、Round、Runner 与回放驱动。覆盖失读关闭锚、地图降为未知、前台错误导致返回拒发。 |
| F02 事件复查 | crates/sugar-core/src/route_events.rs:890；Engine 把 watchdog 检查移到无票复查之前；桌面事件决策及日志显示原因。事件最多 3 次复查且 ≤4.5 秒，优先已核实退出，否则有明确恢复票据；在途交易不借道重发。 | 旧相同冲突帧突破看门狗期限。真图「计划的启示」经 LiveObserver，注入选项绑定失败，回放断言复查有界、无事件误点及有原因的恢复。 |
| F03 水晶取消 | crates/sugar-core/src/engine.rs 的 CrystalGuard 和应用暂停文案。NotSent 退还取消预算，确认水晶页仍在且持续卡在发送前时，5 秒触发 CrystalSpendGuardBlocked，仍属于水晶红线。 | 基线 5 秒仍再次给取消动作。真实国服充值窗 + 本地 OCR + Runner 替身前台报错，暂停原因匹配，零 tap 到驱动；已发送、送达未知仍按预算。 |
| F04 装备静等 | crates/sugar-core/src/reward_equipment.rs:317、:351、:386。对正式模式装备身份、槽位、提炼按钮未读等缺证分支设置 2.5 秒的局部期限，保留事务优先。 | 原图读出按钮和真实决策，遮字图红→绿；光有送达不记为领取。 |
| F05 商店货架 | crates/sugar-core/src/route_shop.rs:122、:497；Round 传入货架白名单结果并用详情核对预定物品。名称未读每批只看一次详情，付款继续核对名称、货架价格可负担与详情购买键。 | 国服真实货架「拦截」第 4 格。旧版先刷新，新版打开 [830,599]，真实详情走付费交易并保留交易 ID。 |
| F06 错刻印 | crates/sugar-core/src/reward_equipment.rs、reward_flow.rs、round.rs、route_shop.rs:264、:661。收到明确刻印不符的拒买派发后记录货位，送达前失败不当作已拒买，换架丢掉旧标记。 | 正式设置目标「迅捷增伤」，真图「破坏之月」详情为「生成增伤」；隔离去掉接线时开两次，完整规则只开一次。 |
| F07 免费刷新 | crates/sugar-core/src/route_shop.rs:783、:836；crates/sugar-vision/src/crystal_evidence.rs、m3_evidence.rs 取弹窗来源、独立货架指纹及剩余次数。两次尝试无可信变化时离店；自动诊断在有界退出前采集可归因证据。 | 真实免费刷新弹窗模拟确认或退出后回旧货架，基线 37.5 秒内尝试 13 次，修复版最多两次并离店。该回放用替身确认送达，不代表真机实测。 |
| F10 已存法典 | crates/sugar-core/src/round.rs:47、:510、:543、:590，crates/sugar-runner/src/observer.rs 及 runner.rs:779。把选中槽的实读地图与要素按进入回执固定，开启下一轮视觉、开局和事件卡/路线的作用域。0 与读不出分别保留，明确无要素不复用 S5。 | 已存「第零研究所/奇美拉之子」为 6/1，「雾之都市/不启用要素」为 3/0，均经实际法典槽原图和进入后的编队画面。基线后一场无法向规则提供已读地图。两段跨页使用跨档同类国服编队原图模拟响应。 |
| S5 约定 19 | crates/sugar-core/src/settings/compiler.rs:177。设置、DS1 导入、编译、精确标题和选中角色共同驱动入账。 | 基线 Unrestricted。国服真实「约定」在非推荐左槽，选择 [324,311]。原截图止于未选择，测试只注入选中/按钮显色及同名标题裁图作为后续响应，继续由生产 Vision → Round 核对、下发领取、在新分路帧入账一次，没有填造 RoundObservation。 |
| F11 编队热重开 | crates/sugar-core/src/round.rs:223、:317、:1195；entry.rs:155。对已确认的章节、槽、地图/要素、难度签名比较。相同配置保持续跑，变化后停旧编队则返回上层复核。 | 实图同一编队上改零式目标，基线按 TeamEnter [1160,659]，改后按 WaypointReturn [56,33]。 |
| F13 验证卡、入口有界 | crates/sugar-core/src/rules_common.rs:1182、crates/sugar-vision/src/m3_evidence.rs:317；crates/sugar-core/src/codex_entry.rs:825、entry.rs:517。余额未读不能凭亮色确认，明确已有卡且正文核实才可继续；1.5 秒后仍未核实则取消。零式列表设限，难度二次点击及退回不响应时用安全返回。 | 验证卡余额遮挡正例从基线 ExtraRewardConfirm 变成 ExtraRewardCancel；真图 0/4 灰按钮取消，3/4 有效仍提交。静态重放滚动/退回失败，零式于 17.25 秒返回，赛季难度于 11.75 秒返回；基线相同图 31 秒内未到安全退路。 |
| F09/F17 诊断关联 | apps/sugar-desktop/build.rs；apps/sugar-desktop/src/runtime.rs:238、:273、:383；runtime/io.rs:302。按连接记录版本、提交、ZIP SHA、OCR 后端和会话；保存时写入采集时间、请求时间、帧龄和 PNG 哈希。拿不到新帧明确标旧。 | 本地真实资源 + ReplayDriver：正常保存获新帧，静态只读无新抓帧明确标旧；PNG 哈希和磁盘事件会话一致。基线存档 schema 3 缺关联，修复版 schema 4。 |
| F12/F14 桌面壳 | crates/sugar-runner/src/runner.rs:289、:657 加专用观察线程与 1500 ms 观察期限；crates/sugar-ocr-onnx/src/lib.rs:180 用已验证 DLL 哈希比较。同哈希换目录可复用。UI 区分下次开始、重新连接、重启，隐藏桌面无效 c32/c36，S1 定向禁忌未开放写明。 | 挂起原生通道替身旧版没有超时，修复版超时可停止；真实模型复制目录旧 RuntimeConflict，修复后两目录都完成推理。旧与新 UI 本地浏览器 IPC 回放对照；DS1 中 c32/c36 历史值往返保留。 |

## 复现入口与证据文件

- crates/sugar-runner/tests/first_batch.rs 使用 SUGAR_AUDIT_ASSETS（0.2.2 的 runtime-data.zip）、SUGAR_AUDIT_OCR、SUGAR_AUDIT_SETTINGS、SUGAR_AUDIT_ASCRIPT_IMAGES、SUGAR_AUDIT_EQUIPMENT_PNG、SUGAR_AUDIT_CRYSTAL_PNG 和 SUGAR_AUDIT_EMPTY_VALIDATION_PNG。回放测试不依赖实际触控。冻结原图测试通过参数读取，私有图和模型未加入工作区源码。
- crates/sugar-runner/tests/route_first_batch.rs 使用原图目录 SUGAR_AUDIT_ROUTE_DIR；shop_replay.rs 使用本地 SUGAR_SHOP_* 定位原图及模型。桌面专项在 apps/sugar-desktop/src/runtime/tests.rs，指定 SUGAR_TEST_RUNTIME_ASSETS；模型目录复用验证使用 SUGAR_TEST_OCR_MODELS。
- artifacts/first-batch/ 中保留工作区测试、Clippy、实际图回放及冻结 Oracle 输出；旧版各业务红灯见 D:\Codex\audit-batch1-desktop-before-45203f9\rules-extended-red.log。前端红绿在 D:\Codex\audit-batch1-desktop-ui。

## 验收口径

- cargo fmt --all -- --check 与全工作区 Clippy -D warnings 通过。
- cargo test --workspace --all-targets --offline 默认执行 204 项，通过，包含不可逆矩阵、活性测试和 5,000 条随机状态机序列。标有 ignore 的本地原图/模型专项另执行。旧的 Python 决策对照工具未随开源树提供，不计入通过数。冻结 Oracle（关闭 OCR）768/768 帧、24/24 辅助完全一致。
- 以当前可用历史素材和替身覆盖输入确认、吞点和断开。原生 ONNX 若永久不返回，断开不会等待它，但阻塞的底层系统线程没有被强杀。本轮没有真机验证动作物理送达，也没有把跨截图的合成回放标记为实机连帧。
- F08 仓库三槽删档的真实连帧与 S3 未达标的两卡面具，保留在复审后的实机补证范围。
