use crate::{
    ActionIntent, ActionTag, AttemptId, DeliveryReport, FrameSnapshot, InputCommand, PageId,
    ReceiptPolicy, Rotation,
};
use std::collections::VecDeque;

// The observed skip/cancel cycle can take just under ten seconds per round trip.
const LOOP_WINDOW_MS: u64 = 25_000;
const PRIOR_ACTIONS: usize = 5;

/// Frame sequences from the two sides of a repeated navigation loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageLoopEvidence {
    pub prior_sequences: [u64; 2],
    pub current_sequence: u64,
    pub fingerprints: [u64; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Screen {
    page: PageId,
    subtype: Option<u16>,
    rotation: Option<Rotation>,
    fingerprint: u64,
}

impl Screen {
    fn from_frame(frame: FrameSnapshot) -> Option<Self> {
        let page = frame.page;
        if !frame.is_complete()
            || frame.flags.network_retry
            || frame.flags.blank_flash
            || frame.flags.crystal_spend.is_some()
            || matches!(page, PageId::Battle | PageId::Dice | PageId::Loading)
        {
            return None;
        }
        let strict = matches!(
            page,
            PageId::Shop | PageId::Confirmation | PageId::NetworkDialog
        );
        let fingerprint = frame.flags.loop_fingerprint.or_else(|| {
            if strict {
                return None;
            }
            frame
                .board
                .map(|board| board.0)
                .or(frame.motion.map(|motion| motion.0))
        })?;
        Some(Self {
            page,
            subtype: frame.subtype,
            rotation: frame.rotation,
            fingerprint,
        })
    }
}

#[derive(Debug)]
struct Sample {
    screen: Screen,
    sequence: u64,
    action: ActionTag,
    input: InputCommand,
    at_ms: u64,
}

impl Sample {
    fn matches(&self, other: &Self) -> bool {
        self.screen == other.screen
            && self.action == other.action
            && match (&self.input, &other.input) {
                (InputCommand::Tap(a), InputCommand::Tap(b)) => {
                    a.0[0].abs_diff(b.0[0]) <= 4 && a.0[1].abs_diff(b.0[1]) <= 4
                }
                (InputCommand::Back, InputCommand::Back) => true,
                _ => false,
            }
    }
}

#[derive(Debug, Default)]
pub(crate) struct PageLoop {
    staged: Option<(AttemptId, Sample)>,
    sent: VecDeque<Sample>,
}

impl PageLoop {
    pub(crate) fn contains_sequence(&self, sequence: u64) -> bool {
        self.sent.iter().any(|sample| sample.sequence == sequence)
    }

    pub(crate) fn observe(&mut self, frame: FrameSnapshot) {
        let Some(screen) = Screen::from_frame(frame) else {
            *self = Self::default();
            return;
        };
        // A genuine third screen (or a different shelf/board) invalidates the pair.
        if let Some(last) = self.sent.back()
            && screen != last.screen
            && let Some(other) = self
                .sent
                .iter()
                .rev()
                .find(|item| item.screen != last.screen)
            && screen != other.screen
        {
            *self = Self::default();
        }
    }

    pub(crate) fn prepare(
        &mut self,
        frame: FrameSnapshot,
        now_ms: u64,
        intent: &ActionIntent,
    ) -> Option<PageLoopEvidence> {
        use ActionTag::{
            CrystalCancel, DiceCancel, DiceContinue, EscapeConfirm, EscapeMenu, HoldSwipe,
            Reconnect, RecoveryBack, Scroll, StorySafeTap, UnknownSafeTap,
        };
        let screen = Screen::from_frame(frame);
        let Some(screen) = screen.filter(|_| {
            intent.transaction.is_none()
                && intent.action.policy().receipt == ReceiptPolicy::None
                && matches!(intent.input, InputCommand::Tap(_) | InputCommand::Back)
                && !matches!(
                    intent.action,
                    CrystalCancel
                        | DiceCancel
                        | DiceContinue
                        | EscapeConfirm
                        | EscapeMenu
                        | HoldSwipe
                        | RecoveryBack
                        | Reconnect
                        | Scroll
                        | StorySafeTap
                        | UnknownSafeTap
                )
        }) else {
            *self = Self::default();
            return None;
        };
        let sample = Sample {
            screen,
            sequence: frame.sequence,
            action: intent.action,
            input: intent.input.clone(),
            at_ms: now_ms,
        };
        while self
            .sent
            .front()
            .is_some_and(|item| now_ms.saturating_sub(item.at_ms) > LOOP_WINDOW_MS)
        {
            self.sent.pop_front();
        }
        let evidence = (self.sent.len() == PRIOR_ACTIONS
            && !same_page(self.sent[0].screen, self.sent[1].screen)
            && self.sent[0].matches(&self.sent[2])
            && self.sent[0].matches(&self.sent[4])
            && self.sent[1].matches(&self.sent[3])
            && self.sent[1].matches(&sample))
        .then(|| PageLoopEvidence {
            prior_sequences: [self.sent[3].sequence, self.sent[4].sequence],
            current_sequence: sample.sequence,
            fingerprints: [
                self.sent[3].screen.fingerprint,
                self.sent[4].screen.fingerprint,
            ],
        });
        if evidence.is_some() {
            *self = Self::default();
        } else {
            self.staged = Some((intent.attempt, sample));
        }
        evidence
    }

    pub(crate) fn delivery(&mut self, attempt: AttemptId, report: DeliveryReport) {
        if !self.staged.as_ref().is_some_and(|(id, _)| *id == attempt) {
            return;
        }
        let Some((_, sample)) = self
            .staged
            .take()
            .filter(|_| report == DeliveryReport::Sent)
        else {
            return;
        };
        if self.sent.back().is_some_and(|prior| prior.matches(&sample)) {
            self.sent.pop_back();
        }
        self.sent.push_back(sample);
        if self.sent.len() > PRIOR_ACTIONS {
            self.sent.pop_front();
        }
    }
}

fn same_page(first: Screen, second: Screen) -> bool {
    (first.page, first.subtype) == (second.page, second.subtype)
}
