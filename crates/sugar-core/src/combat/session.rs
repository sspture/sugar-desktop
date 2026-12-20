use super::{
    CombatConfig, CombatView, EgoEvidence, Strategy, TaskMode,
    feedback::{Effect, Feedback, Pending, Sample},
    planner::{self, Plan},
};
use crate::{
    ActionIntent, ActionSpec, AttemptId, Completion, DeliveryReport, InputCommand, LogicalPoint,
    PageId, PauseReason, RuleContext, RuleDecision, rules_common::BattleObservation,
};
use serde::Serialize;

const SETTLE_MS: u64 = 90;
const UNREAD_MS: u64 = 8_000;
const TRANSITION_MS: u64 = 30_000;
const AUTO_STALL_MS: u64 = 65_000;
const MAX_REJECTED: u8 = 3;

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CombatPhase {
    #[default]
    Waiting,
    Playing,
    Observing,
    Manual,
    Finished,
}

#[derive(Clone, Debug, Default)]
pub struct CombatState {
    pub phase: CombatPhase,
    pub view: CombatView,
    pub hand_labels: [super::BattleHandLabel; 10],
    pub ego: EgoEvidence,
    pub battles: u32,
    pub cards_played: u32,
    pub turns: u32,
    pub rejected_inputs: u32,
    pub selected_slot: Option<usize>,
    pub decision: String,
    pub reason: String,
    in_battle: bool,
    settled: Option<Sample>,
    proposed: Option<(Effect, Sample)>,
    pending: Option<Pending>,
    /// A pause or game auto-play breaks attribution. Keep the old board to
    /// prevent duplicate input, even while a switch-off is awaiting feedback.
    uncredited: Option<Pending>,
    rejected: u8,
    declare_retried: bool,
    unread_since: Option<(u64, u64)>,
    auto_idle_since: Option<u64>,
    end_ready_since: Option<u64>,
    auto_board: Option<AutoProgress>,
    progress: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AutoProgress {
    ap: u8,
    hand: u8,
    enemies: u8,
}

impl CombatState {
    /// A delivered gesture awaiting screen evidence. It may never earn a receipt.
    pub fn pending_action(&self) -> Option<crate::ActionTag> {
        self.pending.as_ref().map(|p| p.effect.tag())
    }

    pub fn active(&self) -> bool {
        self.in_battle || self.uncredited.is_some()
    }

    pub(crate) fn retain_unverified_input(&mut self, previous: &Self) {
        self.uncredited = previous.uncredited;
        self.pending = previous.pending;
        self.disown_input();
    }

    fn disown_input(&mut self) {
        // When both are present the only active input is Auto(false), which
        // has no play credit and must still be checked before another tap.
        if self.uncredited.is_none() {
            self.uncredited = self.pending.take();
        }
    }

    fn describe(&mut self, text: &str, reason: &str) {
        if self.decision != text {
            self.decision.clear();
            self.decision.push_str(text);
        }
        if self.reason != reason {
            self.reason.clear();
            self.reason.push_str(reason);
        }
    }

    fn manual(&mut self, reason: &str) -> RuleDecision {
        self.phase = CombatPhase::Manual;
        self.describe("请手动接管", reason);
        RuleDecision::Hold(PauseReason::BattleTakeover)
    }

    fn waiting(
        &mut self,
        ctx: &RuleContext,
        cfg: CombatConfig,
        text: &str,
        limit: u64,
    ) -> RuleDecision {
        // A hidden toolbar and an unreadable choice panel have different
        // budgets. Do not charge an auto-play animation to the next prompt.
        let (budget, since) = self.unread_since.get_or_insert((limit, ctx.now_ms));
        if cfg.strategy == Strategy::Auto && *budget != limit {
            *budget = limit;
            *since = ctx.now_ms;
        }
        if cfg.strategy != Strategy::Suggest && ctx.now_ms.saturating_sub(*since) >= limit {
            return self.manual(text);
        }
        self.describe("观察战场", text);
        RuleDecision::Idle
    }

    pub(crate) fn interrupt(&mut self) {
        self.settled = None;
        self.end_ready_since = None;
        self.proposed = None;
        self.ego = EgoEvidence::default();
        self.hand_labels = Default::default();
        self.view.owner_markers.fill(None);
    }

    /// Pause severs all input ownership. A later change may have been caused
    /// by the player and is never booked as our own play.
    pub(crate) fn pause(&mut self) {
        self.interrupt();
        self.disown_input();
        self.unread_since = None;
        self.auto_idle_since = None;
        self.rejected = 0;
        self.declare_retried = false;
        self.selected_slot = None;
        self.auto_board = None;
    }

    pub(crate) fn other_page(
        &mut self,
        ctx: &RuleContext,
        cfg: CombatConfig,
    ) -> Option<RuleDecision> {
        self.interrupt();
        if ctx.frame.is_interrupt() {
            if cfg.mode == TaskMode::Current {
                if ctx.frame.page == PageId::Loading {
                    return Some(self.waiting(ctx, cfg, "等待战斗转场结束", TRANSITION_MS));
                }
                return Some(self.manual("只处理本场战斗，弹窗与奖励由你操作"));
            }
            return None;
        }
        let finished = self.active();
        self.in_battle = false;
        self.pause();
        self.pending = None;
        self.uncredited = None;
        self.view = CombatView::default();
        if cfg.mode == TaskMode::Current {
            if finished || self.phase == CombatPhase::Finished {
                self.phase = CombatPhase::Finished;
                self.describe("本场结束", "已离开战斗，没有操作奖励或下一场");
                return Some(RuleDecision::Hold(PauseReason::BattleComplete));
            }
            return Some(self.manual("请先进入战斗"));
        }
        self.phase = CombatPhase::Waiting;
        if cfg.mode == TaskMode::Assist {
            self.describe("等待战斗", "进入战斗后自动出牌");
            return Some(RuleDecision::Idle);
        }
        self.describe("等待战斗", "战斗外由当前任务继续");
        None
    }

    pub(crate) fn dispatched(&mut self, intent: &ActionIntent) {
        if let Some((effect, before)) = self.proposed.take()
            && intent.action == effect.tag()
        {
            self.pending = Some(Pending {
                effect,
                before,
                attempt: intent.attempt,
                report: None,
                sent_at: before.at,
                left_turn: false,
            });
            self.settled = None;
        }
    }

    pub(crate) fn delivery(&mut self, id: AttemptId, report: DeliveryReport, now: u64) {
        if let Some(pending) = self
            .uncredited
            .as_mut()
            .filter(|action| action.attempt == id)
            && pending.report.is_none()
        {
            if report == DeliveryReport::NotSent {
                self.uncredited = None;
            } else {
                pending.report = Some(report);
                pending.sent_at = now;
            }
            return;
        }
        let Some(pending) = &mut self.pending else {
            return;
        };
        if pending.attempt != id || pending.report.is_some() {
            return;
        }
        if report == DeliveryReport::NotSent {
            self.pending = None;
            self.rejected_inputs = self.rejected_inputs.saturating_add(1);
            self.rejected = self.rejected.saturating_add(1);
            self.describe("重新观察", "上次操作没有发出，重新确认战场");
        } else {
            pending.report = Some(report);
            pending.sent_at = now;
            self.rejected = 0;
        }
    }

    fn offer(
        &mut self,
        cfg: CombatConfig,
        sample: Sample,
        effect: Effect,
        input: InputCommand,
        title: &str,
        why: &str,
    ) -> RuleDecision {
        self.unread_since = None;
        self.auto_idle_since = None;
        self.describe(title, why);
        self.end_ready_since = None;
        if cfg.strategy == Strategy::Suggest {
            return RuleDecision::Idle;
        }
        let Ok(spec) = ActionSpec::with_input(effect.tag(), input, Completion::SamePage) else {
            return self.manual("手势越界，未发送");
        };
        self.proposed = Some((effect, sample));
        RuleDecision::Offer(spec)
    }

    fn await_feedback(&mut self, sample: Sample) -> Option<RuleDecision> {
        let pending = self.pending.as_mut()?;
        let effect = pending.effect;
        let verdict = pending.check(sample);
        match verdict {
            Feedback::Await => {
                self.describe(
                    "核对操作结果",
                    match effect {
                        Effect::Auto(_) => "等待自律开关变化，不重复切换",
                        Effect::Speed => "等待加速状态更新",
                        Effect::End => "等待下一回合发牌",
                        Effect::Play(_) => "等手牌更新",
                        Effect::Choice(_) => "等待选牌界面关闭",
                        Effect::Declare => "等待宣战按钮消失",
                        Effect::CloseInfo => "等待怪物信息关闭",
                    },
                );
                Some(RuleDecision::Idle)
            }
            Feedback::VerifyShorterHand => {
                self.describe("核对操作结果", "手牌数量减少，仍需核实选中的卡是否离手");
                Some(RuleDecision::Idle)
            }
            Feedback::Takeover => Some(self.manual("没看到操作生效，已暂停")),
            Feedback::RetryDeclaration if self.declare_retried => {
                Some(self.manual("宣战已补点一次，仍停留在原画面"))
            }
            Feedback::RetryDeclaration => {
                self.pending = None;
                self.declare_retried = true;
                None
            }
            Feedback::Verified | Feedback::AdvancedWithoutReceipt => {
                self.pending = None;
                if verdict == Feedback::Verified {
                    match effect {
                        Effect::Play(_) => self.cards_played = self.cards_played.saturating_add(1),
                        Effect::End => self.turns = self.turns.saturating_add(1),
                        _ => {}
                    }
                }
                self.selected_slot = None;
                self.progress = self.progress.saturating_add(1);
                self.describe(
                    "重新规划",
                    match (verdict, effect) {
                        (Feedback::AdvancedWithoutReceipt, Effect::Auto(false)) => {
                            "出现选牌框，选完再核对自律开关"
                        }
                        (Feedback::AdvancedWithoutReceipt, _) => "看不出这张牌是否打出，暂不计数",
                        _ => "战况有变，重新选牌",
                    },
                );
                Some(RuleDecision::Milestone(crate::ProgressMark(self.progress)))
            }
        }
    }

    fn await_uncredited(&mut self, sample: Sample, mode: TaskMode) -> Option<RuleDecision> {
        let pending = self.uncredited.as_mut()?;
        let interrupted_play =
            mode == TaskMode::Assist && matches!(pending.effect, Effect::Play(_));
        let feedback = if interrupted_play && pending.hand_advanced(&sample) {
            Feedback::AdvancedWithoutReceipt
        } else {
            pending.check(sample)
        };
        match feedback {
            Feedback::Verified | Feedback::AdvancedWithoutReceipt => {
                self.uncredited = None;
                self.describe("重新规划", "战斗画面已变化，之前的动作不计入本次结果");
                Some(RuleDecision::Idle)
            }
            Feedback::Await | Feedback::VerifyShorterHand => {
                self.describe(
                    if interrupted_play {
                        "核对手牌变化"
                    } else {
                        "核对暂停前操作"
                    },
                    "画面尚未变化，避免重复出牌或切换开关",
                );
                Some(RuleDecision::Idle)
            }
            Feedback::Takeover | Feedback::RetryDeclaration => {
                Some(self.manual("之前的动作可能已经送达，请手动推进画面再继续"))
            }
        }
    }

    pub(crate) fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: CombatConfig,
        obs: BattleObservation,
        hand_labels: &[super::BattleHandLabel; 10],
    ) -> RuleDecision {
        self.proposed = None;
        if !self.in_battle {
            self.in_battle = true;
            self.battles = self.battles.saturating_add(1);
            self.phase = CombatPhase::Waiting;
            self.unread_since = None;
        }
        self.view = obs.combat;
        self.hand_labels.clone_from(hand_labels);
        self.phase = if cfg.strategy == Strategy::Suggest {
            CombatPhase::Observing
        } else {
            CombatPhase::Playing
        };
        if self.rejected >= MAX_REJECTED {
            return self.manual("连续三次未能发送，请检查连接或手动接管");
        }
        let sample = Sample {
            obs,
            at: ctx.now_ms,
            sequence: ctx.frame.sequence,
        };
        let since = match self.settled {
            Some(prev) if prev.stable_with(&sample) => prev.at,
            _ => {
                self.settled = Some(sample);
                self.ego = EgoEvidence::default();
                self.end_ready_since = None;
                self.selected_slot = None;
                return self.waiting(ctx, cfg, "等两帧操作区一致", TRANSITION_MS);
            }
        };
        if ctx.now_ms.saturating_sub(since) < SETTLE_MS {
            return RuleDecision::Idle;
        }
        let previous = self.settled.replace(sample).expect("stable sample exists");
        self.ego = if previous.obs.ego == obs.ego {
            obs.ego
        } else {
            EgoEvidence::default()
        };
        let mut sample = sample;
        // A hint is eligible for ranking after the same two observations
        // used to verify the card identities.
        for (index, hint) in self.view.tactics.iter_mut().enumerate() {
            if *hint != previous.obs.combat.tactics[index] {
                *hint = super::CardTactic::Unknown;
            }
        }
        // A manual play cannot be verified while auto-play is on. Only
        // interrupt a reported drag on a stable, unobstructed toolbar.
        if cfg.mode == TaskMode::Assist
            && cfg.strategy == Strategy::Yuki
            && !obs.card_choice
            && obs.enemy_info == Some(false)
            && obs.declaration_needed.or(obs.declaration_sample) != Some(true)
            && !self.view.manual_lock
            && self.view.auto == Some(true)
            && self.view.auto_point.is_some_and(toolbar)
            && self
                .pending
                .as_ref()
                .or(self.uncredited.as_ref())
                .is_some_and(|p| matches!(p.effect, Effect::Play(_)) && p.report.is_some())
        {
            self.disown_input();
            self.selected_slot = None;
            return self.toggle_auto(ctx, cfg, sample, false);
        }
        if let Some(decision) = self.await_feedback(sample) {
            return decision;
        }
        if let Some(decision) = self.await_uncredited(sample, cfg.mode) {
            return decision;
        }
        self.selected_slot = None;
        if obs.card_choice {
            let Some((index, point)) = planner::choice(&self.view, cfg.priority) else {
                return self.waiting(ctx, cfg, "等选牌框加载完成", UNREAD_MS);
            };
            return self.offer(
                cfg,
                sample,
                Effect::Choice(index),
                InputCommand::Tap(point),
                &format!("选第 {} 张牌", index + 1),
                "自主选牌，按可见卡位和当前偏好选择",
            );
        }
        if obs.enemy_info == Some(true) {
            return self.offer(
                cfg,
                sample,
                Effect::CloseInfo,
                InputCommand::Tap([640, 30].into()),
                "关闭怪物信息",
                "怪物信息遮挡了战场",
            );
        }
        if obs.enemy_info.is_none() {
            return self.waiting(ctx, cfg, "怪物信息层尚未读清", UNREAD_MS);
        }
        if obs.declaration_needed.or(obs.declaration_sample) == Some(true) {
            // A hand counter (05/10) is visible even before declaration. The
            // crossed button is not an actionable hand or a live turn.
            if self.view.hand.iter().any(Option::is_some) || self.view.end_turn.is_some() {
                return self.waiting(ctx, cfg, "等战斗开始", UNREAD_MS);
            }
            if cfg.strategy == Strategy::Yuki && self.view.auto == Some(true) {
                if cfg.is_sortie() {
                    return self.manual("当前出现游戏自律，请核对是否仍在出击中");
                }
                return self.toggle_auto(ctx, cfg, sample, false);
            }
            return self.offer(
                cfg,
                sample,
                Effect::Declare,
                InputCommand::Tap([655, 589].into()),
                if self.declare_retried {
                    "补点宣战"
                } else {
                    "发起攻击"
                },
                "宣战按钮稳定可见",
            );
        }
        sample.obs.combat.tactics = self.view.tactics;
        // The HP stripe can move while an attack is still animating. Use
        // the emergency ranking only after both frames show low health.
        if previous
            .obs
            .combat
            .team_vitals
            .hp_percent
            .is_none_or(|hp| hp > 40)
        {
            sample.obs.combat.team_vitals.hp_percent = None;
        }
        for (vitals, prior) in sample
            .obs
            .combat
            .enemy_vitals
            .iter_mut()
            .zip(previous.obs.combat.enemy_vitals)
        {
            if !vitals
                .hp_percent
                .zip(prior.hp_percent)
                .is_some_and(|(a, b)| a.abs_diff(b) <= 3)
            {
                vitals.hp_percent = None;
            }
        }
        self.turn(ctx, cfg, sample)
    }

    fn toggle_auto(
        &mut self,
        ctx: &RuleContext,
        cfg: CombatConfig,
        sample: Sample,
        wanted: bool,
    ) -> RuleDecision {
        let Some(point) = sample.obs.combat.auto_point.filter(|point| toolbar(*point)) else {
            return self.waiting(ctx, cfg, "还没找到自律开关", UNREAD_MS);
        };
        self.offer(
            cfg,
            sample,
            Effect::Auto(wanted),
            InputCommand::Tap(point),
            if wanted {
                "启用游戏自律"
            } else {
                "关闭游戏自律"
            },
            if wanted {
                "自律明确关闭，由游戏接手出牌"
            } else {
                "等自律关闭再出牌"
            },
        )
    }

    fn turn(&mut self, ctx: &RuleContext, cfg: CombatConfig, sample: Sample) -> RuleDecision {
        let view = &sample.obs.combat;
        if cfg.strategy != Strategy::Suggest {
            if cfg.is_sortie() && cfg.strategy != Strategy::Yuki {
                return self.manual("独立出击仅允许友纪出牌");
            }
            if cfg.is_sortie() && view.auto == Some(true) {
                return self.manual("当前出现游戏自律，请核对是否仍在出击中");
            }
            if view.manual_lock && cfg.strategy == Strategy::Auto {
                return self.manual(super::GAME_AUTO_UNAVAILABLE);
            }
            let Some(auto) = view.auto.or_else(|| view.manual_lock.then_some(false)) else {
                return self.waiting(
                    ctx,
                    cfg,
                    "自律开关隐藏或被遮挡，等待动作结束",
                    TRANSITION_MS,
                );
            };
            let wanted = cfg.strategy == Strategy::Auto;
            if auto != wanted {
                return self.toggle_auto(ctx, cfg, sample, wanted);
            }
            if cfg.speed_up
                && view.speed == Some(false)
                && let Some(point) = view.speed_point.filter(|point| toolbar(*point))
                && point.0[0] > 1130
            {
                return self.offer(
                    cfg,
                    sample,
                    Effect::Speed,
                    InputCommand::Tap(point),
                    "开启战斗加速",
                    "当前没有加速",
                );
            }
            if auto {
                return self.observe_auto(ctx);
            }
        }
        match planner::plan(view, cfg) {
            Plan::Play {
                index,
                target,
                cost,
                budget,
                count,
                tactic_reason,
            } => {
                let Some(card) = view.hand[index] else {
                    return self.manual("选中的手牌已离开操作区");
                };
                self.selected_slot = Some(index);
                let from = card.point;
                let input = InputCommand::Swipe {
                    from,
                    to: target,
                    path: vec![LogicalPoint::new(from.0[0], from.0[1].saturating_sub(80))].into(),
                    duration_ms: 235,
                    end_hold_ms: 150,
                };
                let rank = view
                    .enemies
                    .iter()
                    .flatten()
                    .position(|p| *p == target)
                    .map_or(0, |n| n + 1);
                let mut reason = if card.kind == super::CardKind::Attack {
                    format!(
                        "费用 {cost}，目标为左起第 {rank} 个敌人。本手可打 {count} 张，共 {budget} 点"
                    )
                } else {
                    format!("这张 {cost} 费，预计能打 {count} 张，共 {budget} 点")
                };
                if let Some(tactic_reason) = tactic_reason {
                    reason = format!("{tactic_reason}。{reason}");
                }
                self.offer(
                    cfg,
                    sample,
                    Effect::Play(index),
                    input,
                    &format!("第 {} 张 · {}", index + 1, card.kind.label()),
                    &reason,
                )
            }
            Plan::End(point) => {
                let since = *self.end_ready_since.get_or_insert(ctx.now_ms);
                if ctx.now_ms.saturating_sub(since) < 400 {
                    return self.waiting(ctx, cfg, "再看看有没有牌能打", UNREAD_MS);
                }
                self.offer(
                    cfg,
                    sample,
                    Effect::End,
                    InputCommand::Tap(point),
                    "结束回合",
                    "行动点不足且没有可用的零费牌",
                )
            }
            Plan::Wait(why) => self.waiting(
                ctx,
                cfg,
                why,
                if view.end_turn.is_some() {
                    UNREAD_MS
                } else {
                    TRANSITION_MS
                },
            ),
        }
    }

    fn observe_auto(&mut self, ctx: &RuleContext) -> RuleDecision {
        // A readable auto switch ends a transition. Only a changed board
        // proves battle progress, so a flickering switch cannot hide a stall.
        self.unread_since = None;
        let view = self.view;
        if let (Some(ap), Some(hand), Some(_)) = (view.ap, view.hand_count, view.end_turn) {
            let board = AutoProgress {
                ap,
                hand,
                enemies: view.enemies.iter().flatten().count() as u8,
            };
            let previous = self.auto_board.replace(board);
            if previous != Some(board) {
                self.auto_idle_since = Some(ctx.now_ms);
                self.progress = self.progress.saturating_add(1);
                self.describe("游戏自律中", "战斗进行中");
                return RuleDecision::Milestone(crate::ProgressMark(self.progress));
            }
        }
        let since = *self.auto_idle_since.get_or_insert(ctx.now_ms);
        if ctx.now_ms.saturating_sub(since) >= AUTO_STALL_MS {
            return self.manual("开了自律，战斗一直没动");
        }
        self.describe("游戏自律中", "游戏负责出牌，等待下一次状态变化");
        RuleDecision::Idle
    }
}

fn toolbar(point: LogicalPoint) -> bool {
    (1020..=1176).contains(&point.0[0]) && (18..=63).contains(&point.0[1])
}
