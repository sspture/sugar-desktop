# 非水晶重型事务锁瘦身方案

本轮只读梳理。以下改动待复审。信用点下限、免费和付费刷新、法典金币和珠子选择、预设删卡、目标计数及 DS1 均按现有含义保留。沙漏耗尽的水晶充能提示始终取消，取消持续受阻时保留硬暂停。手动暂停、停止和玩家配置的停刷条件继续生效。

## 可以拆轻的锁

| 流程 | 现有锁和影响 | 建议退路 |
| --- | --- | --- |
| 引擎动作占用 | 不可逆动作共同使用 `IrreversibleTx`、`ReceiptOnly` 和可挂起动作。一般超时 3 秒，付费奖励 5 秒。正式模式超时已经能退役并重读，但存续时 `BlockedTransaction` 会拦当前页规则，`quarantined` 又在原访问内把重发请求引向通用退出。暂停会冻结并在恢复后重置期限。 | 区分「当下输入占用」和「等后续画面结果」。送达边界后给当前操作约 1.5–3 秒看反馈。离开所属画面或到限时释放输入占用，读新帧按页面正常推进。保留同笔去重和旧确认点禁止补发。`NotSent` 可用新帧重新决定。`DeliveryUnknown` 或输入超时后，原确认最多发送一次。 [动作策略](../crates/sugar-core/src/policy.rs#L123) · [暂停与恢复](../crates/sugar-core/src/engine.rs#L622) · [正式退役](../crates/sugar-core/src/engine.rs#L1134) · [占用和隔离](../crates/sugar-core/src/engine.rs#L1314) |
| 商店信用点刷新 | `paid_refresh.confirmation` 在商店直接回 `Idle`。已开启弹窗的业务状态还参与 `protected`，超时释放依赖引擎退役和 Round 清理配对。信用点读空已经有一次新帧重读，仍空就离店。免费刷新另有货架指纹和次数跟踪。 | 保留免费/付费开关、现有信用点下限和独立免费次数防循环。仅凭本次刷新动作、弹窗来源和已核实按钮确认。付款状态到限后，在商店有新货架就扫描新货架，仍是原货架就离店。余额读空且开启下限时，短读后跳过付费刷新。 [刷新占用](../crates/sugar-core/src/route_shop.rs#L409) · [余额分支](../crates/sugar-core/src/route_shop.rs#L710) · [付款确认](../crates/sugar-core/src/route_shop.rs#L860) |
| 商店买卡、买装和欲望 | `PaidRewardConfirm` 在引擎持有 5 秒锁，收件角色、名称和确认键也有各自的等待状态。普通付费回执可通过回到商店收口，欲望购买还串联欲望页和具名回执。非付费奖励可能被 `payment_pending`、删卡、冥想的遗留状态整页封住。 | 详情符合买入目标、装备刻印和按钮条件时照常买。任一关键项持续读空，约 2 秒后走现有拒买或上层。付款送达不明则释放详情页占用，允许新货架或后续奖励继续处理；把已点过的货位与货架、商品、角色绑定，刷新前不重新买同一件。欲望已进入中间页的上下文继续随页面走。 [收件页等待](../crates/sugar-core/src/reward_handlers.rs#L314) · [名字和按钮](../crates/sugar-core/src/reward_handlers.rs#L544) · [付款动作与回执](../crates/sugar-core/src/reward_handlers.rs#L663) |
| 法典合成、重合成与赛季观测 | `blocks_generic_modal()` 只要合成、存档、替换、重合成、赛季观测或人工观察状态未清就拦弹窗。新候选和赛季词条还有最长 6 秒稳定等待。法典业务过期已有专门清理入口。 | 锁和识别各自计时。合成按钮和金币/珠子按设置照常选。点击 1.5–3 秒后允许其他页面规则推进，识别确实还在加载时继续看新帧，稳定期按现有两帧规则。候选未变化且原收费提示仍在时取消并返回；已进候选或赛季页就按当前列表继续。保留词条排除、全淘汰才重合成、当前难度兜底和过渡法典返回原槽。 [弹窗归属](../crates/sugar-core/src/codex_entry.rs#L288) · [重合成进度](../crates/sugar-core/src/codex_entry.rs#L1387) · [观测过期](../crates/sugar-core/src/codex_entry.rs#L1615) |
| 预设删卡及部分确认 | `protect_modal()` 在任何删卡请求存活时为真。提交后有约 6 秒等待，选择态共有 90 秒兜底。张数读空已经约 3 秒退，按钮读空的 2.5 秒退路还依赖可见跳过键。`Round` 也把旧商店或事件删卡请求用于拦确认弹窗。 | 预设、选中卡身份、实际张数和两阶段确认照常核实。保护只覆盖当前刚发出的删卡确认及其部分/容量弹窗。按钮、张数或列表持续不清时，走已识别的取消或跳过；没有跳过键就按已确认的返回路径有限退出一次。列表还在滑到新内容时保留正常搜索范围。超时、切页或人工暂停后清掉未送出的选卡上下文，提交结果单独等到账。 [全域模态保护](../crates/sugar-core/src/reward_cards.rs#L341) · [超时与张数](../crates/sugar-core/src/reward_cards.rs#L1164) · [按钮错位](../crates/sugar-core/src/reward_cards.rs#L1301) |
| 普通确认、治疗、验证卡和附属流程 | `Round` 会把刷新、删卡、法典和冥想的挂起标志拼成 `common.modal.protected`，在途交易还会清掉普通确认许可。通用规则先拦 `protected`，再因为 OCR 少字走取消。治疗和额外战利品还有自己的付款或领取状态。 | 用「来源动作 + 当前弹窗图色布局 + 最近一帧」识别归属，免费跳过、免费刷新、普通提示可凭已知来源和亮确认键推进。读不清余额时不猜信用点限额或验证卡数量，短等待后按现有不领取/取消继续。骰子充能先于全部通用确认，连同漏读 OCR 的固定图色识别一起保留。将其他来源的通用 OCR 水晶推断迁成骰子来源限定，避免普通提示被误封；这项也待复审。 [跨页置保护](../crates/sugar-core/src/round.rs#L1135) · [普通确认退路](../crates/sugar-core/src/rules_common.rs#L915) · [额外战利品](../crates/sugar-core/src/rules_common.rs#L1174) · [骰子来源判断](../crates/sugar-core/src/dice.rs#L30) |
| 桌面待核交易、暂停和启动 | 前端展示交易编号并要求确认/人工取消；旧收据阻止应用新的自动保存设置。普通手动暂停已有可恢复路径。Debug 模式 `stop_runner` 会保留活动回执，可能拒绝停止或断开。 | 事件之外的普通待核交易降为可查看的诊断状态。停止、断开、手动暂停恢复和再次开始不依赖人工点击清除。新一轮照常读最新保存参数，并用配置和运行代次防止旧回执串到新的一轮。骰子充能取消受阻仍在顶部明确提示，恢复后仍先重新核对并尝试取消。 [应用设置](../apps/sugar-desktop/src/runtime.rs#L503) · [核实接口](../apps/sugar-desktop/src/runtime.rs#L960) · [停止](../apps/sugar-desktop/src/runtime.rs#L1001) · [前端告警](../apps/sugar-desktop/ui/index.html#L89) |

## 继续运行与目标记账分开

1. 输入反馈只决定动作有没有可能送达，以及同一确认能不能再发。记账只消费后续画面证据。当前 `Round` 已经在 `EngineStep::Collected` 后用事务编号和事实序号组装账本 ID，`GoalLedger::receive` 也拒绝未确认与重复 ID，这两个入口可以沿用。 [入账位置](../crates/sugar-core/src/round.rs#L1276) · [账本幂等](../crates/sugar-core/src/goals.rs#L713)
2. 输入占用解除后，可为确实待回执的动作保留有限、无阻塞的结果记录，关联运行代次、操作来源和最早可接受帧。跨进新一轮、换配置、离开可能的结果链或超过结果窗口就丢弃。迟到结果仍能在原轮、原链且证据完整时记一次。超时、退出和 `Sent` 都不产生额度。已有过期清理会同时处理 `common`、刷新、删卡、法典和奖励领域状态，实施时按同一入口拆开「释放占用」和「放弃结果记录」。 [过期清理](../crates/sugar-core/src/round.rs#L1354)
3. 对购买要补一个现有证据缺口。`ShopReturn` 当前只要求回到商店，在拆锁后，取消也可以回店，不能拿它当目标到账。改用具名到账、明确穿戴结果或有归属的购买结果；货架变化和余额变化可核实刷新，但不能单独拿来给卡牌或装备目标记数。删卡继续按真正确认的数量入账，法典和观测继续核实槽位或新候选变化。 [当前回执规则](../crates/sugar-core/src/reward_flow.rs#L187) · [商店刷新回执](../crates/sugar-core/src/route_shop.rs#L315)

## 测试迁移

- 改写 `fault_matrix.rs:92` 和 `state_machine.rs:93` 中把复杂挂起和人工核实当成功条件的非水晶用例。保留原故障组合和 5,000 随机序列，将验收改为到限后恢复可推进、同一购买不二次发送、合格晚回执进账一次、过期或错代次不进账。`acceptance.rs:28` 的卡牌详情往返应验证能处理当前页及匹配回执，暂停冻结时长可以改掉。 [故障矩阵](../crates/sugar-core/tests/fault_matrix.rs#L92) · [属性测试](../crates/sugar-core/tests/state_machine.rs#L93) · [往返测试](../crates/sugar-core/tests/acceptance.rs#L28)
- 改写桌面 `resume_and_cancel_require_current_exact_pending_receipt`，验证未核实非水晶结果存在时仍能暂停、停止、断开和再次开始，且旧回执无法把新参数或新轮数据覆盖。保留目标账本、防重复送达、错误物品拒买、余额阈值、真实普通弹窗以及删卡数量测试。增加「返回商店但未购买」「领取结果晚到」「第二帧属于另一事务」三条失败路径。 [桌面控制测试](../apps/sugar-desktop/src/runtime/tests.rs#L249) · [目标去重](../crates/sugar-core/tests/goals.rs#L62) · [S4 具名回执](../crates/sugar-core/tests/m3b_round.rs#L848)
- 水晶保留实际骰子沙漏耗尽图、固定图色与 OCR 任一渠道可识别、确认点永不派发、取消送达受阻、`NotSent` 不消耗次数但墙钟到限进入硬暂停。后续 OCR 阶段 1 和 V6 Tiny 用实际业务识别准确率、耗时、骰子充能一组负例验收。原来造一个商店或事件水晶消费弹窗当正例的场景，改为普通业务归属或骰子上下文串页反例。 [骰子优先级](../crates/sugar-core/tests/m3b_round.rs#L393) · [取消送达受阻](../crates/sugar-core/tests/liveness.rs#L307) · [当前泛弹窗水晶分类](../crates/sugar-vision/src/crystal_evidence.rs#L32)
