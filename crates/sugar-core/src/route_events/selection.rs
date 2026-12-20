//! One event choice from the initial tap through confirmation and the next frame.
//! The parent ranks options. Only this module interprets feedback for a pending pick.
use super::*;

fn same_panel_text(before: &[String], after: &[String]) -> bool {
    before
        .iter()
        .flat_map(|line| line.chars().filter(|ch| !ch.is_whitespace()))
        .eq(after
            .iter()
            .flat_map(|line| line.chars().filter(|ch| !ch.is_whitespace())))
}

#[derive(Clone, Debug)]
pub(super) struct Selection {
    layout: usize,
    pub(super) ordinal: usize,
    event_id: Option<EventId>,
    stage: Option<EventStageId>,
    board: Option<BoardFingerprint>,
    source_visit: PageVisit,
    option: EventOption,
    pub(super) kind: SelectionKind,
    preference_rank: Option<usize>,
    panels: Vec<FallbackPanel>,
    panel_boards: Vec<Option<BoardFingerprint>>,
    panel_lines: Vec<Vec<String>>,
    read_title: Option<String>,
    read_options: Vec<Option<String>>,
    required: Option<u8>,
    waypoint_activation: bool,
    selection_x: u16,
    sequence: u64,
    at_ms: u64,
    retried: bool,
    confirmation: Option<(u64, u64)>,
}

#[derive(Clone, Debug)]
pub(super) struct DialogueReturn {
    layout: usize,
    ordinal: usize,
    titles: Vec<Option<BoardFingerprint>>,
    rejected: Vec<usize>,
}

impl DialogueReturn {
    // One matching title is enough after a real dialogue, unless another
    // readable slot contradicts it. No readable pair means we don't know yet.
    fn same_options(&self, layout: usize, panels: &[FallbackPanel]) -> Option<bool> {
        if layout != self.layout {
            return Some(false);
        }
        let mut matched = None;
        for (old, panel) in self.titles.iter().zip(panels) {
            if let Some((before, now)) = old.zip(panel.title) {
                if before != now {
                    return Some(false);
                }
                matched = Some(true);
            }
        }
        matched
    }
}

impl RouteEvents {
    pub(super) fn select_preferred(
        &mut self,
        ctx: &RuleContext,
        view: &EventEvidence,
        layout: usize,
        ordinal: usize,
        rank: usize,
    ) -> RuleDecision {
        let decision = self.select(ctx, view, layout, ordinal, SelectionKind::Catalog, None);
        self.mark_preferred(rank);
        decision
    }

    pub(super) fn mark_preferred(&mut self, rank: usize) {
        if let Some(selection) = &mut self.selected {
            selection.preference_rank = Some(rank);
        }
    }

    pub(super) fn select_readable_preference(
        &mut self,
        ctx: &RuleContext,
        view: &EventEvidence,
        layout: usize,
        preference: (usize, usize),
        candidate: &EventCandidate,
    ) -> RuleDecision {
        let (ordinal, rank) = preference;
        let decision = self.select(ctx, view, layout, ordinal, SelectionKind::TextChoice, None);
        if matches!(decision, RuleDecision::Offer(_))
            && let Some(selected) = &mut self.selected
        {
            // The current slot is known even though the whole board was not bound.
            let option = &candidate.options[ordinal - 1];
            selected.option.key.clone_from(&option.key);
            if view
                .text_review
                .as_ref()
                .is_some_and(|review| review.issue == Some(EventReviewIssue::IncompleteOptions))
            {
                selected
                    .option
                    .automatic_cards
                    .clone_from(&option.automatic_cards);
            }
            selected.preference_rank = Some(rank);
        }
        decision
    }

    pub(super) fn select(
        &mut self,
        ctx: &RuleContext,
        view: &EventEvidence,
        layout: usize,
        ordinal: usize,
        kind: SelectionKind,
        required: Option<u8>,
    ) -> RuleDecision {
        let Some(index) = ordinal.checked_sub(1).filter(|index| *index < layout) else {
            return RuleDecision::Idle;
        };
        let x = CENTERS[layout - 1][index];
        // A proven escape does not verify the catalog row that happened to occupy its slot.
        let mut option = if kind.is_text_choice()
            || matches!(kind, SelectionKind::Fallback(panel) if panel.safe_exit)
        {
            EventOption::default()
        } else {
            view.options.get(index).cloned().unwrap_or_default()
        };
        if kind == SelectionKind::VisibleEquipment {
            option
                .visible_equipment
                .clone_from(&view.options[index].visible_equipment);
        }
        let target = match kind {
            SelectionKind::Fixed | SelectionKind::Fallback(_) => {
                LogicalPoint::new(FIXED_POINTS[layout - 1][index], 664)
            }
            SelectionKind::OpeningGlyph | SelectionKind::Preset => LogicalPoint::new(x, 575),
            SelectionKind::Catalog
            | SelectionKind::OpeningNeutral
            | SelectionKind::VerifiedFixed { .. }
            | SelectionKind::Consensus
            | SelectionKind::VisibleEquipment
            | SelectionKind::TextChoice => option.target.unwrap_or(LogicalPoint::new(x, 575)),
        };
        if !target.in_bounds() || self.rejected.contains(&ordinal) {
            return RuleDecision::Idle;
        }
        self.unread_opening_sequence = None;
        self.selected = Some(Selection {
            layout,
            ordinal,
            event_id: view.event_id.clone(),
            stage: view.stage.clone(),
            board: view.board,
            source_visit: ctx.visit,
            waypoint_activation: waypoint_activation(view, &option, index),
            option,
            kind,
            preference_rank: None,
            panels: view.fallback_panels.clone(),
            panel_boards: view.panel_boards.clone(),
            panel_lines: view
                .panel_text
                .iter()
                .map(|panel| panel.lines.clone())
                .collect(),
            read_title: view
                .observed_title()
                .or_else(|| {
                    ctx.frame
                        .subtype
                        .and_then(|layout| self.remembered_title(layout, view))
                })
                .map(str::to_owned),
            read_options: view.observed_options().to_vec(),
            required,
            selection_x: target.0[0],
            sequence: ctx.frame.sequence,
            at_ms: ctx.now_ms,
            retried: false,
            confirmation: None,
        });
        offer(ActionTag::EventChoice, target, Completion::SamePage)
    }

    pub(super) fn continue_selection(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> RuleDecision {
        let selected = self
            .selected
            .as_mut()
            .expect("an event selection is active");
        let blocked = view.other_transaction_pending || ctx.has_suspended;
        if selected.kind.is_verified_fixed() && blocked {
            return RuleDecision::Idle;
        }
        let same_catalog = selected.same_catalog(view);
        let same_verified_fixed = selected.same_verified_fixed(view, layout);
        if selected.layout != layout
            || view.selected == SelectionProof::ChangedBoard && !same_catalog
        {
            self.selected = None;
            return RuleDecision::Idle;
        }
        let lifted = selected.raised_on(view);
        let known_pick = selected.known_choice();
        let available = view
            .options
            .get(selected.ordinal - 1)
            .and_then(|option| option.available);
        if let Some((confirmed, at)) = selected.confirmation {
            // The retry can be either a second confirmation or a re-selection
            // followed by its confirmation. Keep one budget for both paths.
            let reselecting = selected.sequence > confirmed;
            if ctx.frame.sequence <= selected.sequence.max(confirmed)
                || !reselecting && ctx.now_ms.saturating_sub(at) < 3_000
            {
                return RuleDecision::Idle;
            }
            if blocked {
                return RuleDecision::Idle;
            }
            // A missed confirmation never gives permission to pick another slot.
            if lifted
                && (selected.matches_visible_board(ctx.visit, view, true)
                    || same_verified_fixed
                    || same_catalog)
                && (!selected.retried || reselecting)
                && available != Some(false)
            {
                return selected.confirm(ctx);
            }
            if !cfg.debug && selected.back_at_options(cfg, view) {
                if reselecting && ctx.now_ms.saturating_sub(selected.at_ms) < 1_500 {
                    return RuleDecision::Idle;
                }
                if !selected.retried && !selected.option.repeats {
                    return selected.retry_choice(ctx);
                }
                let ordinal = selected.ordinal;
                self.selected = None;
                self.reject_slot(ordinal, view);
                return RuleDecision::Idle;
            }
            return self.guard(ctx, cfg, view, "事件确认后未见可核实的进展");
        }
        let elapsed = ctx.now_ms.saturating_sub(selected.at_ms);
        let ordinary = selected.kind == SelectionKind::Catalog && !selected.panel_boards.is_empty()
            || selected.kind.is_text_choice();
        let folded = lifted && selected.heading_folded(view);
        let same_board =
            (folded || ordinary) && selected.matches_visible_board(ctx.visit, view, lifted);
        let same_after_fold = folded && same_board;
        if same_after_fold && blocked {
            return RuleDecision::Idle;
        }
        if ctx.frame.sequence <= selected.sequence
            || elapsed < 500 && !(lifted && (ordinary || same_after_fold))
        {
            return RuleDecision::Idle;
        }
        if available == Some(false) && !(known_pick && lifted) {
            return self.guard(ctx, cfg, view, "原选项暂不可用");
        }
        if ordinary {
            if blocked {
                return RuleDecision::Idle;
            }
            if (available == Some(true) || same_after_fold || known_pick && lifted) && same_board {
                if lifted {
                    return selected.confirm(ctx);
                }
                if view.selected_ordinal.is_none() && elapsed >= 1_500 && !selected.retried {
                    return selected.retry_choice(ctx);
                }
            }
            if elapsed >= 1_500 {
                return self.guard(ctx, cfg, view, "事件选项点击后未核实同板选中");
            }
            return RuleDecision::Idle;
        }
        let is_fixed = matches!(
            selected.kind,
            SelectionKind::Fixed | SelectionKind::Fallback(_)
        );
        if let SelectionKind::Fallback(prior) = selected.kind {
            let current = view.fallback_panels.get(selected.ordinal - 1);
            let same = current.is_some_and(|panel| {
                panel.available
                    && panel.title == prior.title
                    && (!prior.safe_exit || panel.safe_exit)
            });
            if !same {
                return self.recheck_selection(ctx, cfg, view, elapsed);
            }
        }
        if view.require_verified_options
            && !is_fixed
            && !same_catalog
            && !same_verified_fixed
            && !same_after_fold
        {
            return self.recheck_selection(ctx, cfg, view, elapsed);
        }
        if selected.kind == SelectionKind::OpeningNeutral
            && (!same_catalog
                && !same_after_fold
                && (view.stage != selected.stage || view.identity != EventIdentity::Verified)
                || view.selected_ordinal != Some(selected.ordinal))
        {
            return self.recheck_selection(ctx, cfg, view, elapsed);
        }
        if !is_fixed
            && (view.selected != SelectionProof::Selected
                || same_verified_fixed && view.selected_ordinal.is_none()
                || view
                    .selected_ordinal
                    .is_some_and(|ordinal| ordinal != selected.ordinal)
                || available != Some(true) && !same_after_fold)
        {
            if elapsed < 1_500 {
                return RuleDecision::Idle;
            }
            if (selected.kind == SelectionKind::OpeningGlyph && view.messenger
                || same_verified_fixed && view.selected_ordinal.is_none())
                && available == Some(true)
                && view.selected == SelectionProof::SameBoard
                && !selected.retried
            {
                return selected.retry_choice(ctx);
            }
            return self.guard(ctx, cfg, view, "事件选项点击后未核实选中");
        }
        if selected.kind == SelectionKind::OpeningGlyph && selected.required.is_some() {
            self.removal = Some(EventRemoval {
                required: selected.required,
                entered: false,
            });
        }
        selected.confirm(ctx)
    }

    fn recheck_selection(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        elapsed: u64,
    ) -> RuleDecision {
        if elapsed < 1_500 {
            RuleDecision::Idle
        } else {
            self.guard(ctx, cfg, view, "等待核实原选项")
        }
    }

    /// Apply confirmed business transitions even when the destination belongs to another rule.
    pub fn observe_transition(&mut self, ctx: &RuleContext, view: &EventEvidence) {
        let page = ctx.frame.page;
        if ctx.frame.is_complete()
            && !ctx.frame.flags.network_retry
            && matches!(
                page,
                PageId::FlashList | PageId::FlashEffect | PageId::FlashEffectNext
            )
            && let Some(attempt) = &mut self.event_bonus
            && attempt.divine
        {
            attempt.closed = true;
        }
        if !ctx.frame.is_complete()
            || crate::is_interrupt_page(page)
            || ctx.frame.flags.network_retry
            || page == PageId::Event && !matches!(ctx.frame.subtype, Some(1..=3))
        {
            return;
        }
        if page != PageId::Event
            && !(page == PageId::FlashList
                && self
                    .event_bonus
                    .as_ref()
                    .is_some_and(|attempt| attempt.divine))
        {
            self.event_bonus = None;
        } else if page == PageId::Event
            && let Some(attempt) = &mut self.event_bonus
        {
            if evidence_conflicts(attempt.event.as_ref(), view.event_id.as_ref())
                || evidence_conflicts(attempt.stage.as_ref(), view.stage.as_ref())
            {
                self.event_bonus = None;
            } else {
                attempt.event = attempt.event.take().or_else(|| view.event_id.clone());
                attempt.stage = attempt.stage.take().or_else(|| view.stage.clone());
            }
        }
        if page != PageId::Event {
            self.review_retry = None;
            self.clear_heading();
            if page != PageId::Story {
                self.dialogue = None;
            }
        } else if let Some(layout) = ctx
            .frame
            .subtype
            .filter(|_| view.require_verified_options && !view.partial)
        {
            self.observe_heading(layout, ctx.visit, view);
        }
        let waypoint_equipment = waypoint_reward_page(ctx.frame);
        if page != PageId::Story
            && let Some(visit) = self.waypoint_story.take()
            && waypoint_equipment
        {
            self.waypoint = Some((visit, true));
        }
        if page == PageId::Event && view.treasury.is_none() {
            self.treasury.reward_verified = false;
        }
        if !matches!(page, PageId::Story | PageId::CardRecipient) {
            self.automatic_cards.clear();
        }
        self.treasury_following(ctx.frame);
        if self
            .selected
            .as_mut()
            .is_some_and(|pick| pick.advanced(ctx, view))
        {
            if page == PageId::Event {
                self.rejected.clear();
                self.rejected_id = None;
            }
            let selected = self.selected.take().expect("selection just matched");
            let known_followup = page == PageId::Event
                && view.stage.as_ref().is_some_and(|stage| {
                    selected.stage.as_ref() != Some(stage)
                        && selected.option.next_stages.contains(stage)
                });
            if selected.confirmation.is_some() || known_followup {
                self.review_retry = None;
                if page == PageId::Event {
                    self.event_bonus = None;
                }
                if matches!(page, PageId::Story | PageId::CardRecipient) {
                    self.automatic_cards = selected.option.automatic_cards.clone();
                }
                if selected.kind == SelectionKind::OpeningNeutral {
                    self.opening_neutral = match page {
                        PageId::Story | PageId::CardOffer => Some(NeutralTransition::Offer),
                        PageId::Route | PageId::Safety => Some(NeutralTransition::Restart),
                        _ => None,
                    };
                }
                self.confirmed_taboo_copy =
                    crate::season_s1::is_taboo_copy_option(&selected.option.key);
                if selected.waypoint_activation && selected.confirmation.is_some() {
                    self.waypoint = Some((selected.source_visit, waypoint_equipment));
                    self.waypoint_story = (page == PageId::Story).then_some(selected.source_visit);
                }
                if page == PageId::Story && selected.confirmation.is_some() {
                    self.dialogue = Some(DialogueReturn {
                        layout: selected.layout,
                        ordinal: selected.ordinal,
                        titles: selected.panels.iter().map(|panel| panel.title).collect(),
                        rejected: std::mem::take(&mut self.rejected),
                    });
                }
                if let Some(stage) = selected.stage
                    && !selected.option.next_stages.is_empty()
                {
                    self.chain = Some(EventChain {
                        stage,
                        option: selected.option.key,
                        expected: selected.option.next_stages,
                        confirmed_sequence: ctx.frame.sequence,
                    });
                } else {
                    self.chain = None;
                }
                if (selected.option.removes_now || selected.required.is_some())
                    && matches!(
                        page,
                        PageId::Story
                            | PageId::Settlement
                            | PageId::Removal
                            | PageId::EquipmentOffer
                            | PageId::EquipmentRecipient
                            | PageId::Dice
                    )
                {
                    self.removal = Some(EventRemoval {
                        required: selected.required,
                        entered: page == PageId::Removal,
                    });
                }
            } else if page == PageId::Removal
                && (selected.option.removes_now
                    || selected.required.is_some()
                    || matches!(
                        selected.kind,
                        SelectionKind::OpeningGlyph | SelectionKind::Preset
                    ))
            {
                self.removal = Some(EventRemoval {
                    required: selected.required,
                    entered: true,
                });
            }
        }
        // A new visit can be just an OCR hiccup. Retire exclusions on real progress.
        if page != PageId::Event || view.selected == SelectionProof::ChangedBoard {
            self.rejected.clear();
            self.rejected_id = None;
        }
        if page == PageId::Removal
            && let Some(removal) = self.removal.as_mut()
        {
            removal.entered = true;
        }
        if matches!(
            page,
            PageId::Formation
                | PageId::Route
                | PageId::Safety
                | PageId::Shop
                | PageId::CheckpointNotice
                | PageId::ExplorationResult
        ) {
            self.chain = None;
            self.dialogue = None;
            self.confirmed_taboo_copy = false;
            // A confirmed route boundary ends the event, even after visiting the removal page.
            if self
                .removal
                .is_some_and(|removal| !removal.entered || !ctx.has_suspended)
            {
                self.removal = None;
            }
        }
    }

    pub(super) fn return_from_dialogue(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> Option<RuleDecision> {
        let prior = self.dialogue.as_ref()?;
        let same = prior.same_options(layout, &view.fallback_panels);
        if same.is_none() && ctx.now_ms.saturating_sub(self.began_ms) < 1500 {
            return Some(RuleDecision::Idle);
        }
        let prior = self.dialogue.take()?;
        if same == Some(false) {
            return None;
        }
        self.rejected = prior.rejected;
        self.reject_slot(prior.ordinal, view);
        Some(if cfg.debug {
            RuleDecision::Hold(PauseReason::ActionNeedsUser)
        } else {
            RuleDecision::Idle
        })
    }

    fn reject_slot(&mut self, ordinal: usize, view: &EventEvidence) {
        if !self.rejected.contains(&ordinal) {
            self.rejected.push(ordinal);
        }
        self.rejected_id.clone_from(&view.event_id);
        if self.removal.is_some_and(|removal| !removal.entered) {
            self.removal = None;
        }
        self.review_retry = None;
    }

    // A dialogue can return to the same board between samples. A re-tap of
    // the original choice still has a selection in the pre-dispatch snapshot.
    pub(crate) fn new_confirmation_since(&self, before: &Self) -> Option<(PageVisit, ActionTag)> {
        let selection = self.selected.as_ref()?;
        (!before.selection_active()).then(|| (selection.source_visit, selection.confirm_tag()))
    }

    pub(crate) fn decision(
        &self,
        frame: FrameSnapshot,
        view: &EventEvidence,
        step: &EngineStep,
    ) -> Option<EventDecision> {
        if frame.page != PageId::Event || !frame.is_complete() {
            return None;
        }
        let verified =
            view.identity == EventIdentity::Verified || view.verified_fixed_choice.is_some();
        let heading = frame
            .subtype
            .and_then(|layout| self.remembered_title(layout, view));
        let name = view.observed_title().or(heading);
        let raised_on_same_board = self.selected.as_ref().is_some_and(|selection| {
            selection.raised_on(view)
                && selection.matches_visible_board(selection.source_visit, view, true)
        });
        let mut review = view.text_review.clone();
        if let (Some(name), Some(review)) = (name, &mut review) {
            review.title.get_or_insert_with(|| name.to_owned());
            if raised_on_same_board
                && matches!(
                    review.issue,
                    Some(EventReviewIssue::IncompleteOptions | EventReviewIssue::UnknownOrder)
                )
            {
                review.issue = None;
            }
        }
        let choice = self.selected.as_ref().and_then(|selection| {
            let selecting = matches!(step, EngineStep::Act(intent)
                if matches!(intent.action, ActionTag::EventChoice | ActionTag::EventConfirm | ActionTag::EventFallbackConfirm));
            let issued_now = selecting && (selection.sequence == frame.sequence
                || selection.confirmation.is_some_and(|(sequence, _)| sequence == frame.sequence));
            let still_visible = (selecting || matches!(step, EngineStep::Wait(_)))
                && (selection.board.is_some() && selection.board == view.board || raised_on_same_board)
                && !view.partial && view.selected != SelectionProof::ChangedBoard;
            (issued_now || still_visible).then(|| EventDecisionChoice {
                ordinal: selection.ordinal,
                label: verified.then(|| selection.option.label.clone()).flatten().or_else(|| {
                    selection.read_options.get(selection.ordinal - 1).cloned().flatten()
                }),
                confirming: selection.confirmation.is_some_and(|(seq, _)| seq > selection.sequence),
                fallback: matches!(selection.kind, SelectionKind::Fallback(_))
                    || selection.kind == SelectionKind::TextChoice && selection.preference_rank.is_none(),
                consensus: selection.kind == SelectionKind::Consensus,
                preference_rank: selection.preference_rank,
                verified_default: selection.kind.is_verified_fixed()
                    && selection.preference_rank.is_none(),
                preference_conflict: matches!(selection.kind, SelectionKind::VerifiedFixed { preference_conflict: true }),
            })
        });
        let fallback_ocr_lines = choice.as_ref().filter(|choice| choice.fallback).map(|_| {
            view.panel_text
                .iter()
                .map(|panel| panel.lines.clone())
                .collect()
        });
        // Only the displayed name follows the confirmed pick. Keep the folded
        // frame's OCR review and catalog evidence intact.
        let confirmed_title = self.selected.as_ref().filter(|s| {
            matches!(step, EngineStep::Act(a) if a.action == ActionTag::EventConfirm)
                && raised_on_same_board
                && s.known_choice()
                && s.heading_folded(view)
        });
        Some(EventDecision {
            identity: view.identity,
            title: if name.is_some() {
                EventTitle::Verified
            } else {
                view.title
            },
            name: name
                .or_else(|| confirmed_title?.read_title.as_deref())
                .map(str::to_owned),
            choice,
            declaration_reason: None,
            declaration_stage: None,
            text_review: review,
            fallback_ocr_lines,
            recovery_reason: self
                .review_retry
                .as_ref()
                .filter(|_| !raised_on_same_board)
                .map(|retry| retry.reason)
                .or_else(|| {
                    (!self.rejected.is_empty() && self.selected.is_none())
                        .then_some("事件同组未见进展")
                }),
            safe_exits: (!verified
                && view.require_verified_options
                && !view.fallback_panels.is_empty())
            .then(|| {
                view.fallback_panels
                    .iter()
                    .filter(|panel| panel.available && panel.safe_exit)
                    .count()
            }),
        })
    }
}

// A single omitted, added or substituted character is weak evidence of change.
fn same_or_one_edit(a: &str, b: &str) -> bool {
    let mut left = a.chars();
    let mut right = b.chars();
    loop {
        let (x, y) = (left.next(), right.next());
        if x != y {
            return left.as_str() == right.as_str()
                || x.into_iter().chain(left.clone()).eq(right.clone())
                || y.into_iter().chain(right).eq(left);
        }
        if x.is_none() {
            return true;
        }
    }
}

impl Selection {
    fn same_catalog(&self, view: &EventEvidence) -> bool {
        self.board.is_some()
            && self.board == view.board
            && view.identity == EventIdentity::Verified
            && !view.partial
    }

    fn same_verified_fixed(&self, view: &EventEvidence, layout: usize) -> bool {
        self.kind.is_verified_fixed()
            && (view.verified_fixed_choice == Some(self.ordinal)
                || self.preference_rank.is_some()
                    && view.verified_fixed_choice.is_some()
                    && !view.catalog_candidates.is_empty()
                || view.verified_fixed_choice.is_none()
                    && view.identity != EventIdentity::Verified
                    && self.panels.len() == layout
                    && view.fallback_panels.len() == layout
                    && self
                        .panels
                        .iter()
                        .zip(&view.fallback_panels)
                        .all(|(old, new)| old.title.is_some() && old.title == new.title))
            && !view.partial
    }

    fn confirm(&mut self, ctx: &RuleContext) -> RuleDecision {
        // The first confirmation has its own retry even after a missed selection.
        self.retried = self.confirmation.is_some();
        self.confirmation = Some((ctx.frame.sequence, ctx.now_ms));
        offer(
            self.confirm_tag(),
            self.confirm_point(),
            Completion::Advanced,
        )
    }

    fn advanced(&mut self, ctx: &RuleContext, view: &EventEvidence) -> bool {
        let last_action = self
            .confirmation
            .map_or(self.sequence, |(seq, _)| seq.max(self.sequence));
        if ctx.frame.page != PageId::Event {
            return ctx.frame.sequence > last_action;
        }
        // A bright background can hide both outer panels before the lift.
        // The center keeps its physical position when the layout resolves.
        if self.layout == 1
            && ctx.frame.subtype == Some(3)
            && self.known_choice()
            && self.selection_x == CENTERS[2][1]
            && view.selected == SelectionProof::Selected
            && view.selected_ordinal == Some(2)
            && !view.partial
            && view.identity == EventIdentity::Verified
            && view.stage == self.stage
            && view.event_id == self.event_id
            && view
                .options
                .get(1)
                .is_some_and(|o| o.key == self.option.key && o.available == Some(true))
        {
            self.layout = 3;
            self.ordinal = 2;
        }
        if ctx.frame.sequence <= last_action {
            return false;
        }
        if ctx.frame.subtype.map(usize::from) != Some(self.layout)
            || view.selected == SelectionProof::ChangedBoard && !self.same_catalog(view)
            || self.confirmation.is_some()
                && view.treasury.is_some_and(|treasury| {
                    treasury.layout == TreasuryLayout::Live
                        && treasury.visible.contains(&Some(true))
                })
            || self.new_option_set(view)
            || !view.partial
                && view.selected == SelectionProof::SameBoard
                && view.selected_ordinal.is_none()
                && evidence_conflicts(
                    self.option.visible_equipment.as_ref(),
                    view.options
                        .get(self.ordinal - 1)
                        .and_then(|option| option.visible_equipment.as_ref()),
                )
        {
            return true;
        }
        // A disabled label can bind the catalog for the first time after the pick.
        // A lifted original slot still belongs to this selection.
        let lifted = self.raised_on(view);
        if view.identity != EventIdentity::Verified
            || lifted && self.known_choice()
            || self.kind.is_text_choice()
                && self.stage.is_none()
                && (self.confirmation.is_none()
                    || lifted && self.matches_visible_board(ctx.visit, view, true))
        {
            return false;
        }
        view.event_id.is_some() && view.event_id != self.event_id
            || view.stage.is_some() && view.stage != self.stage
            || evidence_conflicts(self.board, view.board)
    }

    fn confirm_tag(&self) -> ActionTag {
        if matches!(self.kind, SelectionKind::Fallback(_)) || self.kind.is_text_choice() {
            ActionTag::EventFallbackConfirm
        } else {
            ActionTag::EventConfirm
        }
    }

    fn confirm_point(&self) -> LogicalPoint {
        let fixed = matches!(self.kind, SelectionKind::Fixed | SelectionKind::Fallback(_));
        LogicalPoint::new(self.selection_x, if fixed { 664 } else { 683 })
    }

    fn retry_choice(&mut self, ctx: &RuleContext) -> RuleDecision {
        self.retried = true;
        self.at_ms = ctx.now_ms;
        self.sequence = ctx.frame.sequence;
        offer(
            ActionTag::EventChoice,
            LogicalPoint::new(self.selection_x, 575),
            Completion::SamePage,
        )
    }

    fn comparable_options(&self, view: &EventEvidence) -> bool {
        !view.partial
            && view.selected == SelectionProof::SameBoard
            && view.selected_ordinal.is_none()
            && view.observed_options().len() == self.layout
            && self.read_options.len() == self.layout
            && self
                .read_options
                .iter()
                .all(|s| s.as_ref().is_some_and(|s| !s.is_empty()))
    }

    fn same_panel_ink(&self, view: &EventEvidence, index: usize) -> bool {
        self.panel_boards
            .get(index)
            .is_some_and(|old| old.is_some() && Some(old) == view.panel_boards.get(index))
    }

    fn independent_pick(&self) -> bool {
        self.kind == SelectionKind::VisibleEquipment
            || self.kind == SelectionKind::TextChoice && self.preference_rank.is_some()
    }

    pub(super) fn back_at_options(&self, cfg: &EventConfig, view: &EventEvidence) -> bool {
        self.layout > 1
            && (self.known_choice() || self.kind.is_text_choice())
            && !self.waypoint_activation
            && !view.messenger
            && view.treasury.is_none()
            && !view.outside.contains(&self.ordinal)
            && self.option.card_priority.is_none()
            && !self
                .option
                .direct
                .equipment
                .iter()
                .chain(&self.option.downstream.equipment)
                .any(|name| cfg.equipment_targets.contains_key(name))
            && (self.comparable_options(view)
                || self.independent_pick()
                    && !view.partial
                    && view.selected == SelectionProof::SameBoard
                    && view.selected_ordinal.is_none()
                    && self.read_options.len() == self.layout
                    && (0..self.layout).all(|i| self.same_panel_ink(view, i)))
            && !evidence_conflicts(self.read_title.as_deref(), view.observed_title())
            && view.options.len() == self.layout
            && view.options[self.ordinal - 1].available == Some(true)
            && view.options.iter().all(|o| o.available.is_some())
            && self.read_options == view.observed_options()
            && self.panel_lines.len() == view.panel_text.len()
            && self
                .panel_lines
                .iter()
                .zip(&view.panel_text)
                .all(|(old, panel)| same_panel_text(old, &panel.lines))
    }

    fn known_choice(&self) -> bool {
        self.kind == SelectionKind::Catalog
            && self.stage.is_some()
            && self.required.is_none()
            && !self.panel_boards.is_empty()
    }

    fn raised_on(&self, view: &EventEvidence) -> bool {
        view.selected == SelectionProof::Selected && view.selected_ordinal == Some(self.ordinal)
    }

    // After confirmation a follow-up can reuse the layout, heading and an exit.
    // Require two independent changes, never a lift or a single OCR discrepancy.
    pub(super) fn new_option_set(&self, view: &EventEvidence) -> bool {
        let next = view.observed_options();
        if self.confirmation.is_none() || !self.comparable_options(view) {
            return false;
        }
        let mut changed = next.iter().flatten().filter(|name| {
            name.chars().count() >= 2
                && !self
                    .read_options
                    .iter()
                    .flatten()
                    .any(|old| same_or_one_edit(old, name))
        });
        let Some(first) = changed.next() else {
            return false;
        };
        if changed.any(|other| other != first) {
            return true;
        }
        // A missing heading can leave a complete, different multi-line reward.
        next.iter().enumerate().any(|(i, name)| {
            name.is_none()
                && self
                    .panel_lines
                    .get(i)
                    .zip(view.panel_text.get(i))
                    .is_some_and(|(old, new)| {
                        old.len() >= 2
                            && new.lines.len() >= 2
                            && !same_or_one_edit(&old[1..].concat(), &new.lines.concat())
                    })
        })
    }

    fn heading_folded(&self, view: &EventEvidence) -> bool {
        self.read_title.is_some() && view.folded()
    }

    // The check can hide a character. Require unchanged consequences and
    // unchanged active neighbors. Grey slots can show eligibility text instead.
    fn matches_folded_text(&self, view: &EventEvidence) -> bool {
        let picked = self.ordinal - 1;
        let options = view.observed_options();
        if self.read_options.len() != self.layout || options.len() != self.layout {
            return false;
        }
        for (i, (before, after)) in self.read_options.iter().zip(options).enumerate() {
            if i != picked
                && self.panels.get(i).is_some_and(|p| !p.available)
                && view
                    .options
                    .get(i)
                    .is_some_and(|o| o.available == Some(false))
            {
                continue;
            }
            let (Some(old), Some(new)) = (self.panel_lines.get(i), view.panel_text.get(i)) else {
                return false;
            };
            if i != picked {
                let same_ink = self.same_panel_ink(view, i);
                if before != after
                    || !same_panel_text(old, &new.lines)
                    || before.is_none() && !same_ink
                {
                    return false;
                }
                continue;
            }
            if old.len() < 2 || new.lines.len() < 2 || !same_panel_text(&old[1..], &new.lines[1..])
            {
                return false;
            }
            let (Some(a), Some(b)) = (before, after) else {
                return false;
            };
            if a != b
                && !(b.chars().count() >= 3
                    && a.chars().count() == b.chars().count() + 1
                    && same_or_one_edit(a, b)
                    && a.chars()
                        .filter(char::is_ascii_digit)
                        .eq(b.chars().filter(char::is_ascii_digit)))
            {
                return false;
            }
        }
        true
    }

    pub(super) fn matches_visible_board(
        &self,
        visit: PageVisit,
        view: &EventEvidence,
        lifted: bool,
    ) -> bool {
        // observe_transition already retires the choice on a verified stage
        // change. The lift is feedback, not a second catalog lookup.
        if lifted && self.known_choice() {
            return true;
        }
        let index = self.ordinal - 1;
        let title = view.observed_title();
        let options = view.observed_options();
        // OCR can retire the engine's visit when the raised title goes unread.
        // Permit that transition only with fresh evidence for the original slot.
        if !lifted && self.source_visit != visit
            || view.partial
            || self.panel_boards.len() != self.layout
            || view.panel_boards.len() != self.layout
            || evidence_conflicts(self.board, view.board)
            || evidence_conflicts(self.read_title.as_deref(), title)
        {
            return false;
        }
        if lifted
            && self.independent_pick()
            && self
                .panel_lines
                .get(index)
                .zip(view.panel_text.get(index))
                .is_some_and(|(old, new)| {
                    old.len() >= 2
                        && new.lines.len() >= 2
                        && !same_panel_text(&old[1..], &new.lines[1..])
                })
        {
            return false;
        }
        if option_names_conflict(&self.read_options, options) {
            return lifted
                && self.kind.is_text_choice()
                && self.heading_folded(view)
                && self.matches_folded_text(view);
        }
        // Raising an option also folds the title bubble. The new pixels and
        // missing title are expected when the original slot is visibly raised.
        if lifted && self.heading_folded(view) {
            return true;
        }
        let same_ink = |i: usize| self.same_panel_ink(view, i);
        let same_title = self
            .read_title
            .as_deref()
            .zip(title)
            .is_some_and(|(old, new)| old == new);
        let same_catalog = self.board.is_some() && self.board == view.board;
        let same_lines = |i: usize| {
            self.panel_lines
                .get(i)
                .zip(view.panel_text.get(i))
                .is_some_and(|(old, new)| old.len() >= 2 && same_panel_text(old, &new.lines))
        };
        if !lifted || self.layout > 1 {
            return (0..self.layout)
                .filter(|&i| !lifted || i != index)
                .all(|i| {
                    same_ink(i)
                        || lifted
                            && (self.layout == 3 || same_title || same_catalog)
                            && same_lines(i)
                });
        }
        same_ink(index)
            || same_catalog
            || self
                .read_options
                .get(index)
                .and_then(Option::as_deref)
                .zip(options.get(index).and_then(Option::as_deref))
                .is_some_and(|(old, new)| old == new)
            || same_title
                && self
                    .panels
                    .get(index)
                    .and_then(|panel| panel.title)
                    .is_some_and(|old| {
                        view.fallback_panels
                            .get(index)
                            .and_then(|panel| panel.title)
                            == Some(old)
                    })
    }
}
