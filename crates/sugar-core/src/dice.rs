//! Scoped result-page inputs for the pinned dice screen.
use crate::{
    ActionSpec, ActionTag, Completion, CrystalSpend, FrameQuality, FrameSnapshot, LogicalPoint,
    PageId, RuleContext, RuleDecision,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiceStage {
    Result,
    ConfirmReroll,
    InsufficientHourglass,
}

impl DiceStage {
    pub const fn subtype(self) -> u16 {
        match self {
            Self::Result => 10,
            Self::ConfirmReroll => 11,
            Self::InsufficientHourglass => 12,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DiceEvidence {
    pub stage: Option<DiceStage>,
    pub point: Option<LogicalPoint>,
    pub linked_dice: bool,
}

impl DiceEvidence {
    pub fn crystal_spend(self, frame: FrameSnapshot) -> Option<CrystalSpend> {
        if self.stage == Some(DiceStage::InsufficientHourglass) {
            return Some(
                self.point
                    .map_or(CrystalSpend::ConfirmOnly, CrystalSpend::Cancel),
            );
        }
        (frame.page == PageId::Dice
            && frame.subtype == Some(DiceStage::InsufficientHourglass.subtype()))
        .then_some(CrystalSpend::ConfirmOnly)
    }

    pub fn normalize(self, mut frame: FrameSnapshot) -> FrameSnapshot {
        if let Some(stage) = self.stage
            && !frame.flags.network_retry
            && matches!(
                frame.page,
                PageId::Confirmation
                    | PageId::NetworkDialog
                    | PageId::Dice
                    | PageId::Story
                    | PageId::Unknown
                    | PageId::Notice
            )
            && (self.linked_dice
                || !matches!(frame.page, PageId::Story | PageId::Unknown | PageId::Notice))
        {
            frame.page = PageId::Dice;
            frame.subtype = Some(stage.subtype());
            frame.quality = FrameQuality::Known;
            frame.flags.overlay_incomplete = false;
        }
        frame
    }
}

const AFTER_DICE: &[PageId] = &[
    PageId::Dice,
    PageId::Home,
    PageId::HomeAlternate,
    PageId::ItemReceipt,
    PageId::EntryBranch,
    PageId::OldEntry,
    PageId::OldEntryAlternate,
    PageId::CodexSystem,
    PageId::CodexSlot,
    PageId::Formation,
    PageId::NightmarePrompt,
    PageId::Route,
    PageId::Escape,
    PageId::Battle,
    PageId::Event,
    PageId::Safety,
    PageId::Shop,
    PageId::Settlement,
    PageId::CheckpointNotice,
    PageId::OpeningDestiny,
    PageId::CharacterFlash,
    PageId::CharacterCopy,
    PageId::CardOffer,
    PageId::TrainingCard,
    PageId::CardRecipient,
    PageId::FlashList,
    PageId::Conversion,
    PageId::Removal,
    PageId::CopyList,
    PageId::EquipmentOffer,
    PageId::EquipmentRecipient,
    PageId::FlashEffect,
    PageId::FlashEffectNext,
    PageId::ExplorationResult,
    PageId::StorageList,
    PageId::CollapseNotice,
    PageId::PowerNotice,
    PageId::Waypoint44,
    PageId::Waypoint45,
    PageId::Waypoint46,
    PageId::Waypoint47,
    PageId::Waypoint48,
    PageId::Waypoint49,
    PageId::Waypoint50,
    PageId::ClinicReport,
    PageId::Announcement,
    PageId::Login,
    PageId::SeasonActivity,
    PageId::SeasonList,
    PageId::TabooOffer,
    PageId::MaskOffer,
    PageId::MaskEngraving,
    PageId::DesireReward,
    PageId::MemoryOffer,
    PageId::PromiseOffer,
    PageId::Workshop,
    PageId::MemoryReplacement,
    PageId::MemoryUpgrade,
    PageId::Clinic,
    PageId::CodexEntry,
    PageId::CodexSynthesis,
    PageId::CodexChoice,
    PageId::CodexReward,
    PageId::GearEngraving,
    PageId::CardDetail,
    PageId::BossChoice,
    PageId::TunnelMap,
    PageId::ExpandedMap,
];

/// v3-111 only dismisses an already-present reroll/refill prompt. Its result button advances the event.
pub fn decide(ctx: &RuleContext, view: &DiceEvidence) -> Option<RuleDecision> {
    if ctx.frame.flags.network_retry {
        return None;
    }
    if ctx.frame.page != PageId::Dice {
        return (view.linked_dice
            && matches!(ctx.frame.page, PageId::Confirmation | PageId::NetworkDialog))
        .then_some(RuleDecision::Idle);
    }
    if !ctx.frame.is_complete() {
        return Some(RuleDecision::Idle);
    }
    let (tag, target, completion) = match view.stage {
        Some(stage) if ctx.frame.subtype == Some(stage.subtype()) => {
            let tag = if stage == DiceStage::Result {
                ActionTag::DiceContinue
            } else {
                ActionTag::DiceCancel
            };
            (tag, view.point, Completion::OneOf(AFTER_DICE))
        }
        Some(_) => return Some(RuleDecision::Idle),
        None if ctx
            .frame
            .subtype
            .is_some_and(|subtype| (10..=12).contains(&subtype)) =>
        {
            return Some(RuleDecision::Idle);
        }
        None => (
            ActionTag::DiceContinue,
            Some(LogicalPoint::new(712, 647)),
            Completion::Departed,
        ),
    };
    Some(
        target
            .and_then(|point| ActionSpec::input(tag, point, completion).ok())
            .map_or(RuleDecision::Idle, RuleDecision::Offer),
    )
}
