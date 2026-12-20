use crate::{ActionTag, LogicalPoint};

macro_rules! pages {
    ($($name:ident = $number:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        #[repr(u16)]
        pub enum PageId { $($name = $number),+ }
        impl PageId {
            pub const fn from_raw(raw: u16) -> Option<Self> {
                match raw { $($number=>Some(Self::$name),)+ _=>None }
            }
            pub const fn raw(self) -> u16 {self as u16}
        }
    };
}

pages! {
    Loading=1, Confirmation=2, NetworkDialog=3, Story=4, Unknown=5, Home=6, HomeAlternate=7,
    Notice=8, ItemReceipt=9, EntryBranch=10, OldEntry=11, OldEntryAlternate=12, CodexSystem=13,
    CodexSlot=14, Formation=15, NightmarePrompt=16, Route=17, Escape=18, Battle=19, Event=20,
    Safety=21, Shop=22, Settlement=23, CheckpointNotice=24, OpeningDestiny=25, CharacterFlash=26,
    CharacterCopy=27, CardOffer=28, TrainingCard=29, CardRecipient=30, FlashList=31, Conversion=32,
    Removal=33, CopyList=34, EquipmentOffer=35, EquipmentRecipient=36, FlashEffect=37,
    FlashEffectNext=38, Dice=39, ExplorationResult=40, StorageList=41, CollapseNotice=42,
    PowerNotice=43, Waypoint44=44, Waypoint45=45, Waypoint46=46, Waypoint47=47,
    Waypoint48=48, Waypoint49=49, Waypoint50=50, ClinicReport=51, Announcement=52,
    Login=53, SeasonActivity=54, SeasonList=55, TabooOffer=56, MaskOffer=57,
    MaskEngraving=58, DesireReward=59, MemoryOffer=60, PromiseOffer=61, Workshop=62,
    MemoryReplacement=63, MemoryUpgrade=64, Clinic=65, CodexEntry=66, CodexSynthesis=67,
    CodexChoice=68, CodexReward=69, GearEngraving=70, CardDetail=71, BossChoice=72,
    TunnelMap=73, ExpandedMap=74, Sortie=75, TeamDetail=76,
}

pub const fn is_interrupt_page(page: PageId) -> bool {
    matches!(
        page,
        PageId::Loading
            | PageId::Confirmation
            | PageId::NetworkDialog
            | PageId::Unknown
            | PageId::Notice
            | PageId::ItemReceipt
            | PageId::FlashEffect
            | PageId::FlashEffectNext
            | PageId::Announcement
            | PageId::Clinic
            | PageId::CardDetail
    )
}

pub const fn is_settlement_interrupt(page: PageId) -> bool {
    matches!(
        page,
        PageId::Notice | PageId::ItemReceipt | PageId::FlashEffect | PageId::FlashEffectNext
    )
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PageVisit(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BoardFingerprint(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MotionFingerprint(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameQuality {
    Known,
    Unknown,
    Incomplete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rotation {
    Normal,
    Reversed,
}

/// Positive evidence that the foreground dialog can spend premium crystals.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrystalSpend {
    Cancel(LogicalPoint),
    ConfirmOnly,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FrameFlags {
    pub network_retry: bool,
    pub overlay_incomplete: bool,
    pub blank_flash: bool,
    pub startup_season_observation: bool,
    pub nightmare_retry_ready: bool,
    /// The safety screen shows both disabled rest and an available exit.
    pub rest_finished: bool,
    /// The local survey released a map whose close position became unreadable.
    pub route_survey_exit: bool,
    pub crystal_spend: Option<CrystalSpend>,
    /// Stable semantic content for distinguishing repeated business screens.
    pub loop_fingerprint: Option<u64>,
    /// Shop artwork can identify a shelf when a title temporarily drops out.
    pub shop_loop_art: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReceiptEvidence {
    pub transaction: crate::TransactionId,
    pub action: ActionTag,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameSnapshot {
    pub sequence: u64,
    pub page: PageId,
    pub subtype: Option<u16>,
    pub rotation: Option<Rotation>,
    pub quality: FrameQuality,
    pub flags: FrameFlags,
    pub board: Option<BoardFingerprint>,
    pub motion: Option<MotionFingerprint>,
    pub receipt: Option<ReceiptEvidence>,
}

impl FrameSnapshot {
    pub(crate) fn is_reconnect(self) -> bool {
        self.flags.network_retry || self.page == PageId::NetworkDialog && self.subtype == Some(3)
    }

    pub(crate) fn is_confirmation_dialog(self) -> bool {
        !self.flags.network_retry
            && match self.page {
                PageId::Confirmation => true,
                PageId::NetworkDialog => matches!(self.subtype, None | Some(0..=2)),
                _ => false,
            }
    }

    pub const fn known(sequence: u64, page: PageId) -> Self {
        Self {
            sequence,
            page,
            subtype: None,
            rotation: None,
            quality: FrameQuality::Known,
            flags: FrameFlags {
                network_retry: false,
                overlay_incomplete: false,
                blank_flash: false,
                startup_season_observation: false,
                nightmare_retry_ready: false,
                rest_finished: false,
                route_survey_exit: false,
                crystal_spend: None,
                loop_fingerprint: None,
                shop_loop_art: None,
            },
            board: None,
            motion: None,
            receipt: None,
        }
    }

    pub const fn unknown(sequence: u64, motion: Option<MotionFingerprint>) -> Self {
        Self {
            quality: FrameQuality::Unknown,
            motion,
            ..Self::known(sequence, PageId::Unknown)
        }
    }

    pub const fn with_board(self, board: BoardFingerprint) -> Self {
        Self {
            board: Some(board),
            ..self
        }
    }

    pub const fn with_receipt(self, receipt: ReceiptEvidence) -> Self {
        Self {
            receipt: Some(receipt),
            ..self
        }
    }

    pub fn is_complete(self) -> bool {
        self.quality == FrameQuality::Known
            && self.page != PageId::Unknown
            && !self.flags.overlay_incomplete
    }

    pub(crate) fn key(self) -> FrameKey {
        FrameKey {
            page: self.page,
            subtype: self.subtype,
            rotation: self.rotation,
            board: self.board,
        }
    }

    pub(crate) fn is_interrupt(self) -> bool {
        self.flags.network_retry || is_interrupt_page(self.page)
    }

    /// Whether this page can identify an active game round.
    pub fn indicates_run(self) -> bool {
        use PageId::*;
        matches!(
            self.page,
            Story
                | Route
                | Escape
                | Battle
                | Event
                | Safety
                | Shop
                | Settlement
                | CheckpointNotice
                | OpeningDestiny
                | CharacterFlash
                | CharacterCopy
                | CardOffer
                | TrainingCard
                | CardRecipient
                | FlashList
                | Conversion
                | Removal
                | CopyList
                | EquipmentOffer
                | EquipmentRecipient
                | FlashEffect
                | FlashEffectNext
                | Dice
                | TabooOffer
                | MaskOffer
                | MaskEngraving
                | DesireReward
                | MemoryOffer
                | PromiseOffer
                | Workshop
                | MemoryReplacement
                | MemoryUpgrade
                | GearEngraving
                | BossChoice
                | TunnelMap
                | ExpandedMap
        )
    }

    pub(crate) fn ends_run(self) -> bool {
        use PageId::*;
        matches!(
            self.page,
            Home | HomeAlternate
                | EntryBranch
                | OldEntry
                | OldEntryAlternate
                | Login
                | SeasonActivity
                | CodexEntry
                | CodexSynthesis
                | CodexChoice
        ) || crate::rules_common::escape_destination(self.page)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FrameKey {
    pub page: PageId,
    pub subtype: Option<u16>,
    pub rotation: Option<Rotation>,
    pub board: Option<BoardFingerprint>,
}

impl FrameKey {
    pub fn story_arrow(self) -> bool {
        self.page == PageId::Story && self.subtype.unwrap_or_default() == 0 && self.board.is_some()
    }

    pub fn same_screen(self, other: Self) -> bool {
        (self.page, self.subtype, self.rotation) == (other.page, other.subtype, other.rotation)
    }

    pub fn board_changed(self, other: Self) -> bool {
        self.same_screen(other) && self.board.zip(other.board).is_some_and(|(a, b)| a != b)
    }
}
