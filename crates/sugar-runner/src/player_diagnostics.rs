//! Detect repeatable runtime failures without taking new screenshots or changing decisions.
use std::{
    collections::{HashSet, VecDeque},
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use serde_json::{Value, json};
use sugar_core::{
    ActionIntent, ActionTag, AttemptId, BoardFingerprint, DeliveryReport, EngineStep,
    FrameSnapshot, GoalName, InputCommand, PageId, PageLoopEvidence, PageVisit, PauseReason,
    Recovery, RecoveryIntent, WaitReason, is_interrupt_page,
    notice::NoticeDecision,
    round::RoundObservation,
    route_events::{
        EventDecisionChoice, EventEvidence, EventIdentity, EventOptionId, EventReviewIssue,
        EventStageId, EventTextReview, EventTitle, SelectionProof,
    },
    route_shop::{REFRESH as SHOP_REFRESH, RefreshPrice},
    seasons::Season,
};
use sugar_vision::RgbaFrame;

use crate::{Diagnosis, InputRejection};

const REPEATED_FAILURES: u32 = 3;
const EVENT_GRACE_MS: u64 = 6_000;
const EVENT_REPEAT_MS: u64 = 10_000;
const EVENT_SAMPLE_STABLE_MS: u64 = 250;
const MATCH_WINDOW_MS: u64 = 30_000;
const FALLBACK_TRANSITION_MS: u64 = 10_000;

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

#[derive(Clone, Copy)]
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
    pub event_choice: Option<&'a EventDecisionChoice>,
}

impl IncidentObservation<'_> {
    fn fallback_ordinal(&self) -> Option<usize> {
        self.event_choice
            .filter(|choice| choice.fallback)
            .map(|choice| choice.ordinal)
    }

    fn event_consensus(&self) -> bool {
        self.event_choice.is_some_and(|choice| choice.consensus)
    }

    fn shot(&self) -> IncidentFrame {
        IncidentFrame {
            image: self.image.clone(),
            diagnosis: Arc::clone(self.diagnosis),
        }
    }
}

#[derive(Default)]
pub(crate) struct IncidentTrace {
    before: Option<(IncidentFrame, Option<BoardFingerprint>)>,
    episode: Option<RecoveryEpisode>,
    staged: Option<StagedAction>,
    shop: Option<ShopAttempt>,
    unread_event: Option<UnreadEvent>,
    event_samples: EventSamples,
    sent: Option<FailedAction>,
    delivery_error: Option<FailedAction>,
    loop_frames: Vec<IncidentFrame>,
    fallback: Option<SentFallback>,
    recent: VecDeque<(String, u64)>,
}

struct RecoveryEpisode {
    incident: DiagnosticIncident,
    started_ms: u64,
    round: u64,
    origin: Option<FrameSnapshot>,
    failure: FrameSnapshot,
    requested_round_restart: bool,
    left_round: bool,
    game_stopped: bool,
    attempts: Vec<Value>,
}

impl RecoveryEpisode {
    fn snapshot(&self) -> DiagnosticIncident {
        let mut incident = self.incident.clone();
        incident.details["recoveryAttempts"] = json!(self.attempts);
        incident
    }

    fn step(&mut self, attempt: Value) {
        if self.attempts.len() == 24 {
            self.attempts.remove(0);
            self.incident.details["recoveryAttemptsTruncated"] = json!(true);
        }
        self.attempts.push(attempt);
    }

    fn image(&mut self, role: &str, frame: IncidentFrame) {
        let diagnosis = &frame.diagnosis;
        let metadata = json!({
            "sequence": diagnosis.frame.sequence, "pageId": diagnosis.frame.page.raw(),
            "subtype": diagnosis.frame.subtype, "quality": format!("{:?}", diagnosis.frame.quality),
            "proof": diagnosis.proof,
        });
        let index = self
            .incident
            .frames
            .iter()
            .position(|old| {
                old.diagnosis.frame.sequence == diagnosis.frame.sequence
                    || old.image.source_size() == frame.image.source_size()
                        && old.image.bytes() == frame.image.bytes()
            })
            .unwrap_or_else(|| {
                self.incident.frames.push(frame);
                self.incident.frames.len() - 1
            });
        self.incident.details["evidenceFrames"][role] = metadata;
        self.incident.details["evidenceFrames"][role]["index"] = json!(index);
    }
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
    fallback: Option<Fallback>,
    frame: IncidentFrame,
}

struct Fallback {
    key: String,
    reason: &'static str,
    fields: Vec<String>,
    ordinal: Option<usize>,
    event_stage: Option<EventStageId>,
    event_board: Option<BoardFingerprint>,
    readable_options: Vec<EventOptionId>,
}

struct SentFallback {
    cause: Fallback,
    frame: IncidentFrame,
    sent_ms: u64,
    action: ActionTag,
    attempt: AttemptId,
}

impl Fallback {
    fn detect(view: &IncidentObservation<'_>, action: ActionTag) -> Option<Self> {
        if !view.diagnosis.ocr_available {
            return None;
        }
        let frame = view.diagnosis.frame;
        match (frame.page, action) {
            (PageId::Event, ActionTag::EventChoice) => {
                let event = &view.rules.route.event;
                if event.selected == SelectionProof::Selected
                    || event.title_folded
                    || event.title == EventTitle::Collapsed
                {
                    return None;
                }
                let review = event.text_review.as_ref()?;
                let mut fields = Vec::new();
                if review.title.is_none()
                    && (event.name.is_none() || event.title == EventTitle::OcrAttempted)
                {
                    fields.push("事件标题".into());
                }
                for (i, name) in review.options.iter().enumerate() {
                    if name.is_none() {
                        fields.push(format!("选项{}", i + 1));
                    }
                }
                if fields.is_empty() {
                    let issue = review.issue?;
                    if issue == EventReviewIssue::AmbiguousOrder && view.event_consensus() {
                        return None;
                    }
                    fields.push("选项与事件目录的对应关系".into());
                }
                let fallback_ordinal = view.fallback_ordinal();
                let readable = match event.catalog_candidates.as_slice() {
                    [candidate] if review.issue == Some(EventReviewIssue::IncompleteOptions) => {
                        Some(candidate)
                    }
                    _ => None,
                };
                Some(Self {
                    key: format!(
                        "{:?}:ocrFallback:event:{:016x}",
                        view.season,
                        event_scene(event)
                    ),
                    reason: if fallback_ordinal.is_some() {
                        "事件选项未完整核实，已按备用顺序推进"
                    } else {
                        "事件文字未读全，已用其他依据推进"
                    },
                    fields,
                    ordinal: fallback_ordinal,
                    event_stage: event
                        .stage
                        .clone()
                        .or_else(|| readable.map(|c| c.stage.clone())),
                    event_board: event.board,
                    readable_options: readable
                        .into_iter()
                        .flat_map(|candidate| &candidate.options)
                        .filter(|option| !option.key.as_str().is_empty())
                        .map(|option| option.key.clone())
                        .collect(),
                })
            }
            (PageId::Notice | PageId::ItemReceipt, ActionTag::CloseNotice)
                if view.diagnosis.evidence.as_ref()?["noticeDecision"]["reason"]
                    == NoticeDecision::CloseAfterReceiptTimeout.reason() =>
            {
                Some(Self {
                    key: format!(
                        "{:?}:ocrFallback:receipt:{}:{:?}",
                        view.season,
                        frame.page.raw(),
                        frame.subtype
                    ),
                    reason: "到账回执超时，已关闭通知继续",
                    fields: vec!["到账回执".into()],
                    ordinal: None,
                    event_stage: None,
                    event_board: None,
                    readable_options: Vec::new(),
                })
            }
            _ => None,
        }
    }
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
    PreferenceConflict,
}

impl EventSample {
    fn read(event: &EventEvidence, consensus: bool) -> Option<Self> {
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
            Some(EventReviewIssue::AmbiguousOrder) if consensus => None,
            _ if event.option_variant || review.issue.is_some() && !review.options.is_empty() => {
                (review.issue.is_some() || !known_event_option_group(event, review))
                    .then_some(Self::OptionVariant)
            }
            _ => None,
        }
    }

    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::MissedText => ("missedText", "事件文字漏读"),
            Self::ConflictingRecognition => ("conflictingRecognition", "事件疑似误认"),
            Self::OptionVariant => ("optionVariant", "事件选项变体"),
            Self::PreferenceConflict => (
                "preferenceConflict",
                "画面无法区分分支，玩家偏好不同，采用默认选项",
            ),
        }
    }
}

// These groups explain absent catalog options for diagnostic sampling only.
fn known_event_option_group(event: &EventEvidence, review: &EventTextReview) -> bool {
    let Some(stage) = event.stage.as_ref().map(EventStageId::as_str) else {
        return false;
    };
    let count = review.options.len();
    if event.identity != EventIdentity::Verified
        || event.partial
        || review.title.as_deref().is_none_or(str::is_empty)
        || !(2..=3).contains(&count)
        || event.options.len() != count
    {
        return false;
    }

    let mut numbers = [0; 3];
    let numbers = &mut numbers[..count];
    for (number, (option, label)) in numbers
        .iter_mut()
        .zip(event.options.iter().zip(&review.options))
    {
        if option.available.is_none() || label.as_deref().is_none_or(str::is_empty) {
            return false;
        }
        let Some(id) = option
            .key
            .as_str()
            .strip_prefix(stage)
            .and_then(|suffix| suffix.strip_prefix("_s"))
            .filter(|suffix| matches!(suffix.as_bytes().first(), Some(b'1'..=b'9')))
            .and_then(|suffix| suffix.parse::<u8>().ok())
        else {
            return false;
        };
        *number = id;
    }
    numbers.sort_unstable();
    if numbers.windows(2).any(|pair| pair[0] == pair[1]) {
        return false;
    }

    matches!(
        (stage, &*numbers),
        ("uk_sys_s02_01a", [1 | 2 | 4..=8, 1 | 2 | 4..=8, 9..=16])
            | ("uk_300_s02_13b-1", [1..=5, 6, 7])
            | ("uk_402_s01_12a", [1..=3, 4, 5])
            | ("uk_904_s01_07b", [1, 2 | 3, 4])
            | ("uk_401_s01_10a" | "uk_401_s01_12d", [1..=4, 1..=4, 1..=4])
            | (
                "uk_evt_s02_03a-1" | "uk_evt_s02_03b-1" | "uk_evt_s02_03c-1" | "uk_evt_s02_03d-1",
                [1..=7, 1..=7, 1..=7]
            )
            | ("uk_905_s02_14b", [2, 5] | [1, 3, 4])
    )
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
        if kind != EventSample::PreferenceConflict {
            let Some(pending) = self.pending.as_ref().filter(|pending| pending.key == key) else {
                self.pending = Some(PendingEventSample {
                    key,
                    at_ms: view.now_ms,
                    sequence,
                });
                return None;
            };
            // Give the engine's OCR recheck one chance before archiving the board.
            let stable_ms = if view.diagnosis.ocr_available
                && event.identity != EventIdentity::Verified
                && matches!(view.step, EngineStep::Wait(_) | EngineStep::Recover(_))
            {
                EVENT_GRACE_MS
            } else {
                EVENT_SAMPLE_STABLE_MS
            };
            if sequence <= pending.sequence || view.now_ms.saturating_sub(pending.at_ms) < stable_ms
            {
                return None;
            }
        }
        self.pending = None;
        self.seen.insert(key);
        let (sample, title) = kind.label();
        // The decision precedes the delivery report. A choice here is neither
        // an idle wait nor evidence that the game has advanced.
        let (outcome, label, suffix) = match view.step {
            EngineStep::Act(intent) if intent.action == ActionTag::EventChoice => {
                ("selecting", "选择时采样", ":selecting")
            }
            _ => ("waiting", "识别时采样", ""),
        };
        Some(DiagnosticIncident {
            key: format!(
                "{:?}:eventSample:{sample}:{scene:016x}{suffix}",
                view.season
            ),
            title: format!("{title} · {label}"),
            frames: vec![view.shot()],
            details: json!({
                "kind": "eventSample",
                "outcome": outcome,
                "sample": sample,
                "title": event.name.as_ref().or_else(|| review.and_then(|read| read.title.as_ref())),
                "stage": event.stage.as_ref().map(|stage| stage.as_str()),
                "issue": review.and_then(|read| read.issue).map(|issue| format!("{issue:?}")),
                "options": review.map(|read| &read.options),
                "selectedPosition": view.event_choice.map(|choice| choice.ordinal).or(event.selected_ordinal),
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
    pub(crate) fn remember(&mut self, view: &IncidentObservation<'_>) {
        let frame = view.diagnosis.frame;
        if self.episode.is_none()
            && confirmed_business_frame(view)
            && (!matches!(view.step, EngineStep::Act(intent) if recovery_input(intent, false))
                && !matches!(
                    view.step,
                    EngineStep::HoldForUser(_) | EngineStep::Recover(_)
                ))
            && !frame.flags.startup_season_observation
        {
            let board = if frame.page == PageId::Event {
                verified_event_board(&view.rules.route.event)
            } else {
                None
            };
            self.before = Some((view.shot(), board));
        }
    }

    pub(crate) fn intervention(
        &mut self,
        now_ms: u64,
        round: u64,
        frame: FrameSnapshot,
        picture: Option<IncidentFrame>,
        missing: Option<&str>,
        mut incident: DiagnosticIncident,
    ) -> Option<DiagnosticIncident> {
        if self.episode.is_some() {
            return None;
        }
        incident.key = format!("intervention:{}", frame.sequence);
        incident.details["recoveryEpisode"] = json!(true);
        incident.details["recoveryOutcome"] = json!("unknown");
        incident.details["startedMs"] = json!(now_ms);
        incident.details["round"] = json!(round);
        let before = incident
            .frames
            .first()
            .filter(|shot| shot.diagnosis.frame.sequence < frame.sequence)
            .cloned()
            .or_else(|| self.before.as_ref().map(|(image, _)| image.clone()));
        let origin = before.as_ref().map(|shot| {
            let mut frame = shot.diagnosis.frame;
            if frame.page == PageId::Event {
                // The observer supplies the catalog board in rule evidence.
                // Round attaches it to its own copy of the frame.
                frame.board = self
                    .before
                    .as_ref()
                    .filter(|(prior, _)| prior.diagnosis.frame.sequence == frame.sequence)
                    .and_then(|(_, board)| *board);
            }
            frame
        });
        let captured_frames = std::mem::take(&mut incident.frames);
        let mut episode = RecoveryEpisode {
            incident,
            started_ms: now_ms,
            round,
            origin,
            failure: frame,
            requested_round_restart: false,
            left_round: false,
            game_stopped: false,
            attempts: Vec::new(),
        };
        if let Some(before) = before {
            episode.image("before", before);
        } else {
            episode.incident.details["evidenceFrames"]["before"] =
                json!({"missing": "noConfirmedBusinessFrame", "atMs": now_ms});
        }
        // The source may already have captured a modal between the two business
        // frames. Leave one slot free for the eventual verified result.
        if captured_frames.len() >= 3 {
            let middle = &captured_frames[1];
            let role = if episode.incident.details["kind"] == "repeatedPageLoop" {
                "loopOtherSide"
            } else {
                "intermediate"
            };
            episode.image(role, middle.clone());
        }
        if let Some(picture) = picture {
            episode.image("failure", picture);
        } else {
            episode.incident.details["evidenceFrames"]["failure"] =
                json!({"missing": missing, "atMs": now_ms, "sequence": frame.sequence});
        }
        episode.incident.details["evidenceFrames"]["after"] =
            json!({"missing": "progressNotObserved", "atMs": now_ms});
        let snapshot = episode.snapshot();
        self.episode = Some(episode);
        Some(snapshot)
    }

    pub(crate) fn intervention_step(&mut self, now_ms: u64, step: &EngineStep, escaping: bool) {
        if let Some(episode) = &mut self.episode {
            episode.requested_round_restart |= escaping;
            match step {
                EngineStep::Act(intent) if recovery_input(intent, escaping) => {
                    episode.step(json!({"atMs": now_ms, "attemptId": intent.attempt.0,
                        "action": format!("{:?}", intent.action), "input": format!("{:?}", intent.input),
                        "pageVisit": intent.visit.0}));
                }
                EngineStep::Recover(RecoveryIntent {
                    reason,
                    ticket: Some(ticket),
                }) => {
                    episode.step(json!({"atMs": now_ms, "ticket": ticket.0, "reason": format!("{reason:?}")}));
                }
                EngineStep::Recover(RecoveryIntent {
                    reason: reason @ (Recovery::ClearRecognition | Recovery::RecheckFrame),
                    ticket: None,
                }) => {
                    episode.step(json!({"atMs": now_ms, "reason": format!("{reason:?}")}));
                }
                _ => {}
            }
        }
    }

    pub(crate) fn host_result(
        &mut self,
        now_ms: u64,
        ticket: AttemptId,
        launched: bool,
        closed: bool,
        retry: bool,
        available: bool,
    ) -> Option<DiagnosticIncident> {
        let episode = self.episode.as_mut()?;
        episode.game_stopped |= closed || launched;
        episode.step(
            json!({"atMs": now_ms, "ticket": ticket.0, "launchReported": launched,
            "gameClosed": closed, "retryScheduled": retry, "handlerAvailable": available}),
        );
        let mut record = episode.snapshot();
        record.details["hostResultUpdate"] = json!(true);
        Some(record)
    }

    pub(crate) fn progress(
        &mut self,
        view: &IncidentObservation<'_>,
        round: u64,
        escaping: bool,
        evacuated: bool,
    ) -> Option<DiagnosticIncident> {
        let episode = self.episode.as_mut()?;
        episode.left_round |= episode.requested_round_restart && evacuated;
        let frame = view.diagnosis.frame;
        let receipt = confirmed_receipt(view.confirmed, frame, view.step);
        if escaping
            || !(confirmed_business_frame(view) || receipt)
            || frame.sequence <= episode.failure.sequence
            || matches!(
                view.step,
                EngineStep::HoldForUser(_) | EngineStep::Recover(_)
            )
            || matches!(view.step, EngineStep::Act(intent) if recovery_input(intent, escaping))
        {
            return None;
        }
        let outcome = if episode.game_stopped || episode.left_round {
            // A launch acknowledgement, home, or combat animation alone does not
            // prove the task resumed. The ledger advances after verified team entry.
            if episode.round == round || !frame.indicates_run() {
                return None;
            }
            if episode.game_stopped {
                "gameRestarted"
            } else {
                "roundRestarted"
            }
        } else {
            let origin = episode.origin.unwrap_or(episode.failure);
            let changed_page = if episode.incident.details["kind"] == "repeatedPageLoop" {
                episode.incident.details["pages"]
                    .as_array()
                    .is_some_and(|pages| {
                        !pages
                            .iter()
                            .any(|page| page.as_u64() == Some(u64::from(frame.page.raw())))
                    })
            } else {
                origin.page != PageId::Unknown && origin.page != frame.page
            };
            let changed_event = frame.page == PageId::Event
                && origin.page == frame.page
                && changed(verified_event_board(&view.rules.route.event), origin.board);
            if !(receipt || frame.indicates_run() && (changed_page || changed_event)) {
                return None;
            }
            if episode.round != round {
                return self.finish_episode(view.now_ms, "unknown", Some("roundChanged"), None);
            }
            "resumedOriginalRound"
        };
        self.finish_episode(view.now_ms, outcome, None, Some(view.shot()))
    }

    pub(crate) fn finish_episode(
        &mut self,
        now_ms: u64,
        outcome: &str,
        reason: Option<&str>,
        after: Option<IncidentFrame>,
    ) -> Option<DiagnosticIncident> {
        let mut episode = self.episode.take()?;
        episode.incident.details["recoveryOutcome"] = json!(outcome);
        episode.incident.details["finishedMs"] = json!(now_ms);
        episode.incident.details["elapsedMs"] = json!(now_ms.saturating_sub(episode.started_ms));
        if let Some(reason) = reason {
            episode.incident.details["endReason"] = json!(reason);
        }
        if let Some(after) = after {
            episode.image("after", after);
        } else {
            episode.incident.details["evidenceFrames"]["after"] =
                json!({"missing": reason.unwrap_or("progressNotObserved"), "atMs": now_ms});
        }
        Some(episode.snapshot())
    }

    pub(crate) fn intervening(&self) -> bool {
        self.episode.is_some()
    }

    pub(crate) fn known_round(&self) -> bool {
        self.before
            .as_ref()
            .is_some_and(|(shot, _)| shot.diagnosis.frame.indicates_run())
    }

    pub(crate) fn clear(&mut self) {
        // Recovery and manual controls drop the images and in-flight actions.
        // Keep only the bounded key cooldown while this runner is connected.
        *self = Self {
            recent: std::mem::take(&mut self.recent),
            episode: self.episode.take(),
            ..Self::default()
        };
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
                "outcome": "blocked",
                "pages": evidence.pages.map(PageId::raw),
                "priorSequences": evidence.prior_sequences,
                "currentSequence": evidence.current_sequence,
                "savedSequences": frames.iter().map(|frame| frame.diagnosis.frame.sequence).collect::<Vec<_>>(),
            }),
            frames,
        }
    }

    pub(crate) fn observe(&mut self, view: IncidentObservation<'_>) -> Option<DiagnosticIncident> {
        let frame = view.diagnosis.frame;
        // Unknown frames never pass is_complete(). Only a real, ticketed recovery
        // is evidence of a stall, not a recheck, countdown, or cache reset.
        if let EngineStep::Recover(RecoveryIntent {
            reason,
            ticket: Some(ticket),
        }) = view.step
        {
            self.fallback = None;
            let key = format!(
                "{:?}:recoveryRequested:{}:{:?}:{reason:?}",
                view.season,
                frame.page.raw(),
                frame.subtype
            );
            return Some(DiagnosticIncident {
                key,
                title: "卡点已请求自动恢复".into(),
                frames: vec![view.shot()],
                details: json!({"kind":"recoveryRequested", "outcome":"blocked", "reason":format!("{reason:?}"),
                    "ticket":ticket.0, "fromPageId":frame.page.raw(), "sequence":frame.sequence}),
            });
        }
        // Engine::hold clears the active page. The decision still belongs to
        // this exact capture, including when a debug hold was caused by an unread frame.
        if matches!(view.step, EngineStep::HoldForUser(_)) {
            self.fallback = None;
            return self.observe_current(view);
        }
        if !view.confirmed
            || !frame.is_complete()
            || frame.flags.network_retry
            || frame.flags.blank_flash
        {
            return None;
        }
        let advanced = self.advanced(&view);
        self.observe_current(view).or(advanced)
    }

    fn first_report(&mut self, key: &str, now_ms: u64) -> bool {
        self.recent
            .retain(|(_, at)| now_ms.saturating_sub(*at) < MATCH_WINDOW_MS);
        if self.recent.iter().any(|(old, _)| old == key) {
            return false;
        }
        if self.recent.len() == 32 {
            self.recent.pop_front();
        }
        self.recent.push_back((key.to_owned(), now_ms));
        true
    }

    fn advanced(&mut self, view: &IncidentObservation<'_>) -> Option<DiagnosticIncident> {
        let pending = self.fallback.as_ref()?;
        let after = view.diagnosis.frame;
        let before = pending.frame.diagnosis.frame;
        let elapsed = view.now_ms.saturating_sub(pending.sent_ms);
        if elapsed > FALLBACK_TRANSITION_MS || matches!(view.step, EngineStep::Collected(_)) {
            self.fallback = None;
            return None;
        }
        if after.sequence <= before.sequence || is_interrupt_page(after.page) {
            return None;
        }
        if before.page == after.page {
            // Event confirmation can replace all options without leaving page 20.
            // The catalog board identifies the stage and option IDs, not pixels.
            let event = &view.rules.route.event;
            if after.page != PageId::Event
                || !matches!(
                    pending.action,
                    ActionTag::EventConfirm | ActionTag::EventFallbackConfirm
                )
                || event.identity != EventIdentity::Verified
                || event.partial
                || event.title_folded
                || event.title == EventTitle::Collapsed
                || event.selected == SelectionProof::Selected
                || !(changed(event.stage.as_ref(), pending.cause.event_stage.as_ref())
                    || changed(event.board, pending.cause.event_board)
                    || event.board.is_some()
                        && pending.cause.readable_options.iter().any(|prior| {
                            !event.options.iter().any(|current| current.key == *prior)
                        }))
            {
                return None;
            }
        }
        let pending = self.fallback.take()?;
        if !self.first_report(&pending.cause.key, view.now_ms) {
            return None;
        }
        Some(DiagnosticIncident {
            key: pending.cause.key,
            title: pending.cause.reason.into(),
            frames: vec![pending.frame, view.shot()],
            details: json!({
                "kind":"ocrFallback", "outcome":"advanced", "reason":pending.cause.reason,
                "unreadFields":pending.cause.fields, "selectedPosition":pending.cause.ordinal,
                "action":format!("{:?}",pending.action), "attemptId":pending.attempt.0,
                "deliveryReport":"Sent", "fromPageId":before.page.raw(), "toPageId":after.page.raw(),
                "beforeSequence":before.sequence, "afterSequence":after.sequence, "elapsedMs":elapsed,
            }),
        })
    }

    fn observe_current(&mut self, view: IncidentObservation<'_>) -> Option<DiagnosticIncident> {
        let frame = view.diagnosis.frame;
        if matches!(view.step, EngineStep::Collected(_)) {
            self.clear();
            return None;
        }
        if frame.page != PageId::Event {
            self.unread_event = None;
        }
        let fallback = match view.step {
            EngineStep::Act(intent) => Fallback::detect(&view, intent.action),
            _ => None,
        };
        let preference_conflict = matches!(view.step, EngineStep::Act(intent) if intent.action == ActionTag::EventChoice)
            && view
                .event_choice
                .is_some_and(|choice| choice.preference_conflict);
        let training = if preference_conflict {
            Some(EventSample::PreferenceConflict)
        } else {
            (frame.page == PageId::Event
                && self.fallback.is_none()
                && fallback.is_none()
                && view.fallback_ordinal().is_none()
                && !matches!(view.step, EngineStep::HoldForUser(_)))
            .then(|| EventSample::read(&view.rules.route.event, view.event_consensus()))
            .flatten()
        };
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
                (PageId::Shop, ActionTag::ShopRefresh, InputCommand::Tap(_)) => {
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
                fallback,
                frame: view.shot(),
            });
            return sample;
        }
        if let EngineStep::HoldForUser(reason) = view.step {
            let code = match reason {
                PauseReason::User
                | PauseReason::RunComplete
                | PauseReason::QualifiedPlanUnavailable
                | PauseReason::SortieComplete
                | PauseReason::BattleComplete
                | PauseReason::OctopusTargetFound
                | PauseReason::QualifiedCollapse
                | PauseReason::S3Qualified
                | PauseReason::S5QualifiedFinalShop => return None,
                PauseReason::CrystalSpendGuard | PauseReason::CrystalSpendGuardBlocked => {
                    "crystalGuard"
                }
                PauseReason::UnknownInDebug => "unrecognized",
                PauseReason::StalledInDebug => "stalled",
                PauseReason::ActionNeedsUser => "actionNeedsUser",
                PauseReason::FormationPosition | PauseReason::FormationBlocked(_) => {
                    "formationBlocked"
                }
                PauseReason::CodexSlotBlocked(_) => "codexSlotBlocked",
                PauseReason::RecoveryExhausted => "recoveryExhausted",
                PauseReason::QualifiedStall => "qualifiedStall",
                PauseReason::CounterExhausted => "counterExhausted",
                PauseReason::BattleTakeover => "battleTakeover",
            };
            let mut details = json!({
                "kind":"pause", "outcome":"blocked", "reason":format!("{reason:?}"),
                "pageId":frame.page.raw(), "subtype":frame.subtype, "sequence":frame.sequence
            });
            let mut key = format!(
                "{:?}:{}:{:?}:pause:{code}",
                view.season,
                frame.page.raw(),
                frame.subtype
            );
            if let Some(reason) = view.diagnosis.combat_reason() {
                details["combatReason"] = json!(reason);
                key.push(':');
                key.push_str(reason);
            }
            return Some(DiagnosticIncident {
                key,
                title: "运行需要人工核实".into(),
                frames: vec![view.shot()],
                details,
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
        if !matches!(
            view.step,
            EngineStep::Wait(WaitReason::Idle)
                | EngineStep::Recover(RecoveryIntent {
                    reason: Recovery::RecheckFrame,
                    ..
                })
        ) {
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
        let ready =
            event.samples >= 3 && view.now_ms.saturating_sub(event.first_ms) >= EVENT_GRACE_MS;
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
            title: "事件反复读不清 · 仍在等待".into(),
            frames: vec![event.first.clone(), view.shot()],
            details: json!({ "kind":"eventUnread", "outcome":"waiting", "issue": issue.map(|issue| format!("{issue:?}")), "observedForMs": view.now_ms.saturating_sub(event.first_ms), "samples": event.samples }),
        })
    }

    pub(crate) fn delivery(
        &mut self,
        id: AttemptId,
        report: DeliveryReport,
        rejection: Option<&InputRejection>,
    ) -> Option<DiagnosticIncident> {
        if let Some(episode) = &mut self.episode
            && let Some(attempt) = episode
                .attempts
                .iter_mut()
                .rev()
                .find(|attempt| attempt["attemptId"].as_u64() == Some(id.0))
        {
            attempt["delivery"] = json!(format!("{report:?}"));
        }
        let mut action = self.staged.take().filter(|staged| staged.id == id)?;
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
        if let Some(cause) = action.fallback.take() {
            if self
                .fallback
                .as_ref()
                .is_none_or(|old| old.cause.key != cause.key)
            {
                self.fallback = Some(SentFallback {
                    cause,
                    frame: action.frame.clone(),
                    sent_ms: action.now_ms,
                    action: action.tag,
                    attempt: action.id,
                });
            }
        } else if let Some(pending) = &mut self.fallback
            && pending.frame.diagnosis.frame.page == action.frame.diagnosis.frame.page
        {
            if matches!(
                action.tag,
                ActionTag::EventFallbackConfirm | ActionTag::EventConfirm
            ) {
                pending.action = action.tag;
                pending.attempt = action.id;
            } else if action.tag != ActionTag::EventTitleReveal {
                // Expanding a folded title only exposes the next board for comparison.
                self.fallback = None;
            }
        }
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
                            details: json!({ "outcome":"blocked", "unchangedRefreshes": misses, "modalCancelled": cancelled, "refreshPoint": SHOP_REFRESH.0 }),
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
}

fn confirmed_business_frame(view: &IncidentObservation<'_>) -> bool {
    view.confirmed && business_frame(view.diagnosis.frame)
}

pub(crate) fn business_frame(frame: FrameSnapshot) -> bool {
    frame.is_complete()
        && !is_interrupt_page(frame.page)
        && !matches!(frame.page, PageId::Login | PageId::Escape)
        && !frame.flags.network_retry
        && !frame.flags.blank_flash
        && !frame.flags.startup_season_observation
}

pub(crate) fn confirmed_receipt(confirmed: bool, frame: FrameSnapshot, step: &EngineStep) -> bool {
    confirmed && frame.is_complete() && matches!(step, EngineStep::Collected(_))
}

pub(crate) fn verified_event_board(event: &EventEvidence) -> Option<BoardFingerprint> {
    if event.identity == EventIdentity::Verified && !event.partial {
        event.board
    } else {
        None
    }
}

pub(crate) fn recovery_input(intent: &ActionIntent, escaping: bool) -> bool {
    matches!(
        intent.action,
        ActionTag::UnknownSafeTap | ActionTag::RecoveryBack
    ) || escaping
        && matches!(
            intent.action,
            ActionTag::EscapeMenu | ActionTag::EscapeConfirm
        )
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
        details: json!({ "outcome":"blocked", "attemptId": action.id.0, "action": format!("{:?}", action.tag), "deliveryReport": format!("{report:?}"), "reason": reason, "repeatedAttempts": count }),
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
