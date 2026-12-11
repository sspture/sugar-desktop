//! Detect repeatable runtime failures without taking new screenshots or changing decisions.
use std::{
    collections::HashSet,
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use serde_json::{Value, json};
use sugar_core::{
    ActionTag, AttemptId, BoardFingerprint, DeliveryReport, EngineStep, GoalName, InputCommand,
    LogicalPoint, PageId, PageLoopEvidence, PageVisit, PauseReason, Recovery, RecoveryIntent,
    WaitReason, is_interrupt_page,
    round::RoundObservation,
    route_events::{EventEvidence, EventIdentity, EventReviewIssue, EventTitle, SelectionProof},
    route_shop::RefreshPrice,
    seasons::Season,
};
use sugar_vision::RgbaFrame;

use crate::{Diagnosis, InputRejection};

const REPEATED_FAILURES: u32 = 3;
const EVENT_GRACE_MS: u64 = 6_000;
const EVENT_REPEAT_MS: u64 = 10_000;
const EVENT_SAMPLE_STABLE_MS: u64 = 250;
const MATCH_WINDOW_MS: u64 = 30_000;
// The refresh action is a Navigate to this canonical shop control.
const SHOP_REFRESH: LogicalPoint = LogicalPoint::new(150, 674);

#[derive(Clone)]
pub struct IncidentFrame {
    pub image: RgbaFrame,
    pub diagnosis: Arc<Diagnosis>,
}

impl fmt::Debug for IncidentFrame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("IncidentFrame")
            .field("sequence", &self.diagnosis.frame.sequence)
            .field("page", &self.diagnosis.frame.page)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct DiagnosticIncident {
    pub key: String,
    pub title: String,
    pub frames: Vec<IncidentFrame>,
    pub details: Value,
}

pub(crate) struct IncidentObservation<'a> {
    pub now_ms: u64,
    pub season: Season,
    pub visit: PageVisit,
    pub confirmed: bool,
    pub postcondition: bool,
    pub step: &'a EngineStep,
    pub image: &'a RgbaFrame,
    pub diagnosis: &'a Arc<Diagnosis>,
    pub rules: &'a RoundObservation,
}

impl IncidentObservation<'_> {
    fn shot(&self) -> IncidentFrame {
        IncidentFrame {
            image: self.image.clone(),
            diagnosis: Arc::clone(self.diagnosis),
        }
    }
}

#[derive(Default)]
pub(crate) struct IncidentTrace {
    staged: Option<StagedAction>,
    shop: Option<ShopAttempt>,
    unread_event: Option<UnreadEvent>,
    event_samples: EventSamples,
    sent: Option<FailedAction>,
    delivery_error: Option<FailedAction>,
    loop_frames: Vec<IncidentFrame>,
}

struct StagedAction {
    id: AttemptId,
    now_ms: u64,
    season: Season,
    key: String,
    tag: ActionTag,
    visit: PageVisit,
    postcondition: bool,
    action: ObservedAction,
    frame: IncidentFrame,
}

enum ObservedAction {
    ShopRefresh(ShopStock),
    ShopDismiss { cancelled: bool },
    Other,
}

struct ShopStock {
    board: Option<BoardFingerprint>,
    names: [Option<GoalName>; 5],
    credits: Option<u32>,
    refresh_price: Option<RefreshPrice>,
    refresh_available: Option<bool>,
}

impl ShopStock {
    fn read(view: &IncidentObservation<'_>) -> Self {
        let shop = view.rules.route.shop;
        Self {
            board: view.diagnosis.frame.board,
            names: view.rules.shop_item_names.clone(),
            credits: shop.credits,
            refresh_price: shop.refresh_price,
            refresh_available: shop.refresh_available,
        }
    }

    fn changed_from(&self, old: &Self) -> bool {
        changed(self.board, old.board)
            || changed(self.credits, old.credits)
            || changed(self.refresh_price, old.refresh_price)
            || changed(self.refresh_available, old.refresh_available)
            || self
                .names
                .iter()
                .zip(&old.names)
                .any(|(new, old)| changed(new.as_ref(), old.as_ref()))
    }

    fn comparable_to(&self, old: &Self) -> bool {
        self.board.zip(old.board).is_some()
            || self
                .names
                .iter()
                .zip(&old.names)
                .any(|(new, old)| new.as_ref().zip(old.as_ref()).is_some())
    }
}

fn changed<T: PartialEq>(new: Option<T>, old: Option<T>) -> bool {
    new.zip(old).is_some_and(|(new, old)| new != old)
}

struct ShopAttempt {
    action: StagedAction,
    modal: Option<(IncidentFrame, bool)>,
    misses: u32,
}

struct UnreadEvent {
    key: String,
    first: IncidentFrame,
    first_ms: u64,
    last_report_ms: Option<u64>,
    samples: u32,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum EventSample {
    MissedText,
    ConflictingRecognition,
    OptionVariant,
}

impl EventSample {
    fn read(event: &EventEvidence) -> Option<Self> {
        if event.selected == SelectionProof::Selected
            || event.title == EventTitle::Collapsed
            || event.title_folded
        {
            return None;
        }
        let review = event.text_review.as_ref()?;
        match review.issue {
            Some(EventReviewIssue::ContradictingOrder) => Some(Self::ConflictingRecognition),
            Some(EventReviewIssue::UnverifiedBody) => Some(Self::MissedText),
            _ if event.title == EventTitle::OcrAttempted && review.title.is_none()
                || review.options.iter().any(Option::is_none) =>
            {
                Some(Self::MissedText)
            }
            _ if event.option_variant || review.issue.is_some() && !review.options.is_empty() => {
                Some(Self::OptionVariant)
            }
            _ => None,
        }
    }

    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::MissedText => ("missedText", "事件文字漏读"),
            Self::ConflictingRecognition => ("conflictingRecognition", "事件疑似误认"),
            Self::OptionVariant => ("optionVariant", "事件选项变体"),
        }
    }
}

#[derive(Default)]
struct EventSamples {
    visit: Option<PageVisit>,
    pending: Option<PendingEventSample>,
    seen: HashSet<(EventSample, u64)>,
}

struct PendingEventSample {
    key: (EventSample, u64),
    at_ms: u64,
    sequence: u64,
}

impl EventSamples {
    fn observe(
        &mut self,
        view: &IncidentObservation<'_>,
        kind: EventSample,
    ) -> Option<DiagnosticIncident> {
        if self.visit != Some(view.visit) {
            self.visit = Some(view.visit);
            self.pending = None;
            self.seen.clear();
        }
        let event = &view.rules.route.event;
        let review = event.text_review.as_ref();
        let mut hash = DefaultHasher::new();
        event_scene(event).hash(&mut hash);
        event.board.hash(&mut hash);
        view.diagnosis.frame.subtype.hash(&mut hash);
        if event.board.is_none() {
            if let Some(review) = review {
                for option in &review.options {
                    option
                        .as_deref()
                        .map(str::split_whitespace)
                        .into_iter()
                        .flatten()
                        .for_each(|word| word.hash(&mut hash));
                    option.is_some().hash(&mut hash);
                }
            }
            for (index, panel) in event.fallback_panels.iter().enumerate() {
                if review
                    .and_then(|read| read.options.get(index))
                    .is_none_or(Option::is_none)
                {
                    panel.title.hash(&mut hash);
                }
            }
        }
        let scene = hash.finish();
        let key = (kind, scene);
        if self.seen.contains(&key) {
            self.pending = None;
            return None;
        }
        let sequence = view.diagnosis.frame.sequence;
        let Some(pending) = self.pending.as_ref().filter(|pending| pending.key == key) else {
            self.pending = Some(PendingEventSample {
                key,
                at_ms: view.now_ms,
                sequence,
            });
            return None;
        };
        if sequence <= pending.sequence
            || view.now_ms.saturating_sub(pending.at_ms) < EVENT_SAMPLE_STABLE_MS
        {
            return None;
        }
        self.pending = None;
        self.seen.insert(key);
        let (sample, title) = kind.label();
        Some(DiagnosticIncident {
            key: format!("{:?}:eventSample:{sample}:{scene:016x}", view.season),
            title: title.into(),
            frames: vec![view.shot()],
            details: json!({
                "kind": "eventSample",
                "sample": sample,
                "title": event.name.as_ref().or_else(|| review.and_then(|read| read.title.as_ref())),
                "stage": event.stage.as_ref().map(|stage| stage.as_str()),
                "issue": review.and_then(|read| read.issue).map(|issue| format!("{issue:?}")),
                "options": review.map(|read| &read.options),
                "selectedPosition": event.selected_ordinal,
                "selectionProof": format!("{:?}", event.selected),
            }),
        })
    }
}

struct FailedAction {
    key: String,
    frame: IncidentFrame,
    at: u64,
    count: u32,
    visit: PageVisit,
}

impl IncidentTrace {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn track_loop_frame(
        &mut self,
        recent: Option<(&RgbaFrame, &Arc<Diagnosis>)>,
        retains: impl Fn(u64) -> bool,
    ) {
        self.loop_frames
            .retain(|frame| retains(frame.diagnosis.frame.sequence));
        if let Some((image, diagnosis)) = recent
            && retains(diagnosis.frame.sequence)
            && self
                .loop_frames
                .last()
                .is_none_or(|last| last.diagnosis.frame.sequence != diagnosis.frame.sequence)
        {
            self.loop_frames.push(IncidentFrame {
                image: image.clone(),
                diagnosis: Arc::clone(diagnosis),
            });
        }
    }

    pub(crate) fn repeated_page_loop(
        &mut self,
        season: Season,
        evidence: PageLoopEvidence,
        current: IncidentFrame,
    ) -> DiagnosticIncident {
        let mut frames: Vec<_> = self
            .loop_frames
            .drain(..)
            .filter(|frame| {
                evidence
                    .prior_sequences
                    .contains(&frame.diagnosis.frame.sequence)
            })
            .collect();
        if current.diagnosis.frame.sequence == evidence.current_sequence {
            frames.push(current);
        }
        let mut sides = [0, 1].map(|index| {
            let page = frames
                .iter()
                .find(|frame| frame.diagnosis.frame.sequence == evidence.prior_sequences[index])
                .map(|frame| {
                    let frame = frame.diagnosis.frame;
                    (frame.page.raw(), frame.subtype)
                });
            (page, evidence.fingerprints[index])
        });
        sides.sort_unstable();
        DiagnosticIncident {
            key: format!(
                "{season:?}:repeatedPageLoop:{:?}:{:016x}:{:?}:{:016x}",
                sides[0].0, sides[0].1, sides[1].0, sides[1].1,
            ),
            title: "页面反复往返，已触发脱困".into(),
            details: json!({
                "kind": "repeatedPageLoop",
                "priorSequences": evidence.prior_sequences,
                "currentSequence": evidence.current_sequence,
                "savedSequences": frames.iter().map(|frame| frame.diagnosis.frame.sequence).collect::<Vec<_>>(),
            }),
            frames,
        }
    }

    pub(crate) fn observe(&mut self, view: IncidentObservation<'_>) -> Option<DiagnosticIncident> {
        let frame = view.diagnosis.frame;
        if !view.confirmed
            || !frame.is_complete()
            || frame.flags.network_retry
            || frame.flags.blank_flash
        {
            return None;
        }
        if matches!(view.step, EngineStep::Collected(_)) {
            self.clear();
            return None;
        }
        if frame.page != PageId::Event {
            self.unread_event = None;
        }
        let training = (frame.page == PageId::Event
            && !matches!(view.step, EngineStep::HoldForUser(_)))
        .then(|| EventSample::read(&view.rules.route.event))
        .flatten();
        let sample = if let Some(kind) = training {
            self.event_samples.observe(&view, kind)
        } else {
            self.event_samples.pending = None;
            None
        };
        if !is_interrupt_page(frame.page) {
            if frame.page != PageId::Shop {
                self.shop = None;
            }
            for failure in [&mut self.sent, &mut self.delivery_error] {
                if failure.as_ref().is_some_and(|failure| {
                    let old = failure.frame.diagnosis.frame;
                    old.page != frame.page
                        || old.subtype != frame.subtype
                        || changed(frame.board, old.board)
                }) {
                    *failure = None;
                }
            }
        }
        if let EngineStep::Act(intent) = view.step {
            self.unread_event = None;
            if matches!(frame.page, PageId::Battle | PageId::Loading | PageId::Login)
                || matches!(intent.input, InputCommand::TouchUp)
            {
                return sample;
            }
            let action = match (frame.page, intent.action, &intent.input) {
                (PageId::Shop, ActionTag::Navigate, InputCommand::Tap(point))
                    if *point == SHOP_REFRESH =>
                {
                    ObservedAction::ShopRefresh(ShopStock::read(&view))
                }
                (
                    PageId::Confirmation | PageId::NetworkDialog,
                    ActionTag::DismissModal | ActionTag::ShopRefreshConfirm,
                    InputCommand::Tap(point),
                ) if self.shop.is_some() => {
                    let cancelled = intent.action == ActionTag::DismissModal
                        && (view.rules.common.modal.safe_cancel == Some(*point)
                            || point.0 == [435, 454]);
                    ObservedAction::ShopDismiss { cancelled }
                }
                _ => ObservedAction::Other,
            };
            let scene = if frame.page == PageId::Event {
                event_scene(&view.rules.route.event)
            } else {
                0
            };
            let target = match &intent.input {
                InputCommand::Tap(point) => format!("{},{}", point.0[0], point.0[1]),
                InputCommand::Swipe { from, to, .. } => format!("{:?}-{:?}", from.0, to.0),
                InputCommand::Back => "back".into(),
                InputCommand::TouchUp => unreachable!(),
            };
            self.staged = Some(StagedAction {
                id: intent.attempt,
                now_ms: view.now_ms,
                season: view.season,
                key: format!(
                    "{:?}:{}:{:?}:{scene:016x}:{:?}:{target}",
                    view.season,
                    frame.page.raw(),
                    frame.subtype,
                    intent.action
                ),
                tag: intent.action,
                visit: intent.visit,
                postcondition: view.postcondition,
                action,
                frame: view.shot(),
            });
            return sample;
        }
        if let EngineStep::HoldForUser(reason) = view.step {
            let code = match reason {
                PauseReason::User | PauseReason::RunComplete => return None,
                PauseReason::CrystalSpendGuard | PauseReason::CrystalSpendGuardBlocked => {
                    "crystalGuard"
                }
                PauseReason::UnknownInDebug => "unrecognized",
                PauseReason::StalledInDebug => "stalled",
                PauseReason::ActionNeedsUser => "actionNeedsUser",
                PauseReason::RecoveryExhausted => "recoveryExhausted",
                PauseReason::CounterExhausted => "counterExhausted",
            };
            return Some(DiagnosticIncident {
                key: format!(
                    "{:?}:{}:{:?}:pause:{code}",
                    view.season,
                    frame.page.raw(),
                    frame.subtype
                ),
                title: "运行需要人工核实".into(),
                frames: vec![view.shot()],
                details: json!({ "reason": format!("{reason:?}") }),
            });
        }
        if frame.page != PageId::Event {
            return None;
        }
        if training.is_some() {
            self.unread_event = None;
            return sample;
        }
        let event = &view.rules.route.event;
        let review = event.text_review.as_ref();
        let issue = review.and_then(|text| text.issue);
        let blocked = event.require_verified_options
            && event.identity != EventIdentity::Verified
            && (issue.is_some() || event.title == EventTitle::OcrAttempted);
        if !blocked {
            self.unread_event = None;
            return None;
        }
        let recovering = matches!(
            view.step,
            EngineStep::Recover(RecoveryIntent {
                reason: Recovery::Watchdog | Recovery::StaticUnknown,
                ticket: Some(_),
                ..
            })
        );
        if !recovering
            && !matches!(
                view.step,
                EngineStep::Wait(WaitReason::Idle)
                    | EngineStep::Recover(RecoveryIntent {
                        reason: Recovery::RecheckFrame,
                        ..
                    })
            )
        {
            return None;
        }
        let scene = event_scene(event);
        let key = format!(
            "{:?}:{}:{:?}:eventUnread:{scene:016x}:{issue:?}",
            view.season,
            frame.page.raw(),
            frame.subtype
        );
        if self
            .unread_event
            .as_ref()
            .is_none_or(|previous| previous.key != key)
        {
            self.unread_event = Some(UnreadEvent {
                key,
                first: view.shot(),
                first_ms: view.now_ms,
                last_report_ms: None,
                samples: 0,
            });
        }
        let event = self.unread_event.as_mut().expect("event just initialized");
        event.samples = event.samples.saturating_add(1);
        let ready = recovering
            || event.samples >= 3 && view.now_ms.saturating_sub(event.first_ms) >= EVENT_GRACE_MS;
        if !ready
            || event
                .last_report_ms
                .is_some_and(|at| view.now_ms.saturating_sub(at) < EVENT_REPEAT_MS)
        {
            return None;
        }
        event.last_report_ms = Some(view.now_ms);
        Some(DiagnosticIncident {
            key: event.key.clone(),
            title: "事件反复读不清".into(),
            frames: vec![event.first.clone(), view.shot()],
            details: json!({ "issue": issue.map(|issue| format!("{issue:?}")), "observedForMs": view.now_ms.saturating_sub(event.first_ms), "samples": event.samples }),
        })
    }

    pub(crate) fn delivery(
        &mut self,
        id: AttemptId,
        report: DeliveryReport,
        rejection: Option<&InputRejection>,
    ) -> Option<DiagnosticIncident> {
        let action = self.staged.take().filter(|staged| staged.id == id)?;
        if matches!(rejection, Some(InputRejection::ForeignForeground)) {
            self.clear();
            return None;
        }
        if report != DeliveryReport::Sent {
            self.sent = None;
            let reason = rejection.map_or_else(
                || format!("{report:?}"),
                |reason| match reason {
                    InputRejection::ForegroundProbe(_) => "ForegroundProbe".into(),
                    other => format!("{other:?}"),
                },
            );
            return repeated(
                &mut self.delivery_error,
                action,
                &reason,
                "操作未确认送达",
                REPEATED_FAILURES,
                report,
            );
        }
        self.delivery_error = None;
        match &action.action {
            ObservedAction::ShopRefresh(stock) => {
                let previous = self.shop.take();
                let mut misses = 0;
                let result = previous.as_ref().and_then(|history| {
                    let ObservedAction::ShopRefresh(old) = &history.action.action else { return None };
                    if action.now_ms.saturating_sub(history.action.now_ms) > MATCH_WINDOW_MS || stock.changed_from(old) {
                        return None;
                    }
                    let cancelled = history.modal.as_ref().is_some_and(|(_, cancel)| *cancel);
                    if !cancelled && !stock.comparable_to(old) {
                        return None;
                    }
                    misses = history.misses.saturating_add(1);
                    // Free refreshes leave after the second unchanged attempt.
                    let threshold = if cancelled && stock.refresh_price == Some(RefreshPrice::Free) {
                        1
                    } else {
                        REPEATED_FAILURES
                    };
                    (misses >= threshold).then(|| {
                        let mut frames = vec![history.action.frame.clone()];
                        frames.extend(history.modal.iter().map(|(frame, _)| frame.clone()));
                        frames.push(action.frame.clone());
                        DiagnosticIncident {
                            key: format!("{:?}:shop:refresh:{}", action.season, if cancelled {"cancelLoop"} else {"unchangedShelf"}),
                            title: if cancelled {"商店刷新反复取消"} else {"商店刷新后货架未变"}.into(),
                            frames,
                            details: json!({ "unchangedRefreshes": misses, "modalCancelled": cancelled, "refreshPoint": SHOP_REFRESH.0 }),
                        }
                    })
                });
                self.shop = Some(ShopAttempt {
                    action,
                    modal: None,
                    misses,
                });
                self.sent = None;
                result
            }
            ObservedAction::ShopDismiss { cancelled } => {
                if let Some(shop) = self.shop.as_mut() {
                    shop.modal = Some((action.frame, *cancelled));
                }
                self.sent = None;
                None
            }
            ObservedAction::Other if action.postcondition => repeated(
                &mut self.sent,
                action,
                "unadvanced",
                "操作送达后未推进",
                REPEATED_FAILURES + 1,
                report,
            ),
            ObservedAction::Other => {
                self.sent = None;
                None
            }
        }
    }

    pub(crate) fn recovery_failed(
        season: Season,
        reason: Recovery,
        retry_scheduled: bool,
        frame: Option<IncidentFrame>,
    ) -> DiagnosticIncident {
        let page = frame.as_ref().map(|shot| shot.diagnosis.frame.page.raw());
        DiagnosticIncident {
            key: format!("{season:?}:recoveryFailed:{reason:?}"),
            title: "自动恢复失败".into(),
            frames: frame.into_iter().collect(),
            details: json!({"reason": format!("{reason:?}"), "retryScheduled": retry_scheduled, "lastRecognizedPageId": page}),
        }
    }
}

fn repeated(
    previous: &mut Option<FailedAction>,
    action: StagedAction,
    reason: &str,
    title: &str,
    minimum: u32,
    report: DeliveryReport,
) -> Option<DiagnosticIncident> {
    let key = format!("{}:{reason}", action.key);
    let prior = previous.take().filter(|prior| {
        prior.key == key
            && prior.visit == action.visit
            && action.now_ms.saturating_sub(prior.at) <= MATCH_WINDOW_MS
    });
    let count = prior
        .as_ref()
        .map_or(1, |prior| prior.count.saturating_add(1));
    let result = prior.filter(|_| count >= minimum).map(|prior| DiagnosticIncident {
        key: key.clone(),
        title: title.into(),
        frames: vec![prior.frame, action.frame.clone()],
        details: json!({ "attemptId": action.id.0, "action": format!("{:?}", action.tag), "deliveryReport": format!("{report:?}"), "reason": reason, "repeatedAttempts": count }),
    });
    *previous = Some(FailedAction {
        key,
        frame: action.frame,
        at: action.now_ms,
        count,
        visit: action.visit,
    });
    result
}

fn event_scene(event: &EventEvidence) -> u64 {
    let mut hash = DefaultHasher::new();
    if let Some(stage) = &event.stage {
        stage.as_str().hash(&mut hash);
    } else if let Some(name) = event
        .name
        .as_deref()
        .or_else(|| event.text_review.as_ref()?.title.as_deref())
    {
        name.split_whitespace()
            .for_each(|part| part.hash(&mut hash));
    } else {
        event.board.hash(&mut hash);
        for panel in &event.fallback_panels {
            panel.title.hash(&mut hash);
        }
    }
    hash.finish()
}

#[cfg(test)]
#[path = "player_diagnostics_tests.rs"]
mod tests;
