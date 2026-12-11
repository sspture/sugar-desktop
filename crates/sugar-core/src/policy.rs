use crate::PageId;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TransactionId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AttemptId(pub u64);

/// Coordinates in the upright canonical 1280 × 720 landscape.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct LogicalPoint(pub [u16; 2]);

impl LogicalPoint {
    pub const fn new(x: u16, y: u16) -> Self {
        Self([x, y])
    }
    pub const fn in_bounds(self) -> bool {
        self.0[0] < 1280 && self.0[1] < 720
    }
}
impl From<[u16; 2]> for LogicalPoint {
    fn from(value: [u16; 2]) -> Self {
        Self(value)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InputCommand {
    Tap(LogicalPoint),
    Swipe {
        from: LogicalPoint,
        to: LogicalPoint,
        path: Box<[LogicalPoint]>,
        duration_ms: u32,
        end_hold_ms: u32,
    },
    TouchUp,
    Back,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectKind {
    IdempotentNav,
    Stateful,
    IrreversibleTx,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetryPolicy {
    Never,
    Limited(u8),
    Navigation { fast_retries: u8, backoff_ms: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PausePolicy {
    Discard,
    Retain,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InterruptPolicy {
    Suspend,
    Dismiss,
    Settlement,
    RetireOnPreview,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptPolicy {
    None,
    RetireOnUnexpectedPage,
    RequireVerifiedReceipt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActionPolicy {
    pub effect: EffectKind,
    pub timeout_ms: u64,
    pub retry: RetryPolicy,
    pub pause: PausePolicy,
    pub interrupt: InterruptPolicy,
    pub receipt: ReceiptPolicy,
    pub lock_instance: bool,
    pub dismiss_on: &'static [PageId],
}

impl ActionPolicy {
    const fn navigation(timeout_ms: u64) -> Self {
        Self {
            effect: EffectKind::IdempotentNav,
            timeout_ms,
            retry: RetryPolicy::Navigation {
                fast_retries: 3,
                backoff_ms: 6000,
            },
            pause: PausePolicy::Discard,
            interrupt: InterruptPolicy::Suspend,
            receipt: ReceiptPolicy::None,
            lock_instance: false,
            dismiss_on: &[],
        }
    }

    const fn stateful(timeout_ms: u64, retries: u8) -> Self {
        Self {
            effect: EffectKind::Stateful,
            timeout_ms,
            retry: if retries == 0 {
                RetryPolicy::Never
            } else {
                RetryPolicy::Limited(retries)
            },
            pause: PausePolicy::Discard,
            interrupt: InterruptPolicy::Suspend,
            receipt: ReceiptPolicy::None,
            lock_instance: true,
            dismiss_on: &[],
        }
    }

    const fn irreversible(timeout_ms: u64) -> Self {
        Self {
            effect: EffectKind::IrreversibleTx,
            timeout_ms,
            retry: RetryPolicy::Never,
            pause: PausePolicy::Discard,
            interrupt: InterruptPolicy::Suspend,
            receipt: ReceiptPolicy::RequireVerifiedReceipt,
            lock_instance: true,
            dismiss_on: &[],
        }
    }
}

const NAV: ActionPolicy = ActionPolicy::navigation(3000);
const STATE: ActionPolicy = ActionPolicy::stateful(3000, 0);
const STATE_RETRY: ActionPolicy = ActionPolicy::stateful(3000, 1);
const TX: ActionPolicy = ActionPolicy::irreversible(3000);
const fn dismiss(policy: ActionPolicy, pages: &'static [PageId]) -> ActionPolicy {
    ActionPolicy {
        interrupt: InterruptPolicy::Dismiss,
        dismiss_on: pages,
        ..policy
    }
}
const TRACKED: ActionPolicy = ActionPolicy {
    receipt: ReceiptPolicy::RetireOnUnexpectedPage,
    pause: PausePolicy::Discard,
    ..STATE
};
const PROTECTED_DIALOG: ActionPolicy = ActionPolicy {
    pause: PausePolicy::Retain,
    ..STATE_RETRY
};

macro_rules! actions {
    ($($tag:ident => $policy:expr),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub enum ActionTag {$($tag),+}
        impl ActionTag {
            pub const ALL: &'static [Self]=&[$(Self::$tag),+];
            pub const fn policy(self)->ActionPolicy {
                match self {$(Self::$tag=>$policy),+}
            }
        }
    };
}

// The thirteen irreversible tags correspond to runtime.py IRREVERSIBLE_ACTIONS.
// Business rules supply foreground/postcondition evidence when migrated.
actions! {
    ClinicConfirm=>TX, CodexSynthesis=>TX, CodexStore=>TX, ExtraRewardOpen=>TX, ExtraRewardConfirm=>TX,
    ShopRefreshConfirm=>TX, PaidRewardConfirm=>TX, CodexReroll=>TX,
    RemovalConfirm=>TX, RemovalPartialConfirm=>TX, SeasonObservation=>TX, RewardCodexProvisional=>TX,
    CodexGodConfirm=>TX,

    Navigate=>NAV, HomeOpen=>NAV, BranchEntry=>NAV, LoginEnter=>NAV, CodexReturn=>NAV, FormationExit=>NAV,
    NightmareConfirm=>NAV, EscapeClose=>NAV, OpenSafetyShop=>NAV, LeaveShop=>NAV, SafetySkip=>NAV,
    CheckpointConfirm=>NAV, SkipReward=>NAV, RefineFreeEquipment=>NAV, WaypointReturn=>NAV,
    ClinicReportConfirm=>NAV, EnterSeason=>NAV, WorkshopLeave=>NAV, GearEngravingSkip=>NAV,
    Reconnect=>dismiss(NAV,&[PageId::NetworkDialog]), CloseNotice=>dismiss(NAV,&[PageId::Notice,PageId::ItemReceipt]),
    CloseAnnouncement=>dismiss(NAV,&[PageId::Announcement]), CloseCardDetail=>dismiss(NAV,&[PageId::CardDetail]),
    FlashEffectSkip=>dismiss(STATE_RETRY,&[PageId::FlashEffect,PageId::FlashEffectNext]),
    FlashEffectChoose=>dismiss(ActionPolicy::stateful(1500,3),&[PageId::FlashEffect,PageId::FlashEffectNext]),
    BottomConfirm=>dismiss(NAV,&[PageId::Notice,PageId::ItemReceipt,PageId::Settlement,PageId::CheckpointNotice,PageId::MemoryUpgrade]),
    SettlementContinue=>ActionPolicy {interrupt:InterruptPolicy::Settlement,lock_instance:true,..NAV},
    UnknownSafeTap=>ActionPolicy {interrupt:InterruptPolicy::Dismiss,..STATE},
    RecoveryBack=>NAV, CrystalCancel=>PROTECTED_DIALOG,

    RouteSelect=>STATE_RETRY, TunnelNode=>STATE_RETRY, TunnelRecord=>STATE_RETRY, StoryContinue=>STATE_RETRY,
    StorySafeTap=>STATE,
    TeamModeSwitch=>STATE_RETRY, TeamEnter=>STATE_RETRY, CodexEnter=>STATE_RETRY, SeasonEnter=>STATE_RETRY,
    SeasonSelectionReturn=>STATE_RETRY, BossSelect=>STATE_RETRY, EventTitleReveal=>STATE_RETRY,
    EventChoice=>STATE_RETRY, EventFallbackConfirm=>STATE_RETRY, EventBadge=>STATE_RETRY,
    SafetyShopProbe=>STATE, SafetyMeditation=>STATE_RETRY, SafetyGoldFlash=>STATE_RETRY,
    MeditationConfirm=>STATE_RETRY, StorageContinue=>STATE_RETRY, StorageDelete=>STATE, ClinicExitAfterPayment=>STATE_RETRY,
    ExtraRewardCancel=>dismiss(PROTECTED_DIALOG,&[PageId::Confirmation]), RemovalMemoryLimitCancel=>dismiss(PROTECTED_DIALOG,&[PageId::Confirmation]),
    RemovalSafeSkip=>STATE_RETRY, RemovalPreviewSelect=>STATE_RETRY,
    PresetListSelect=>ActionPolicy {interrupt:InterruptPolicy::RetireOnPreview,..STATE_RETRY},
    ShopOpen=>STATE_RETRY, EscapeMenu=>STATE_RETRY, EscapeConfirm=>STATE_RETRY,
    DiceCancel=>PROTECTED_DIALOG, DiceContinue=>STATE_RETRY, SimpleRewardConfirm=>STATE_RETRY,
    CopyActorConfirm=>ActionPolicy::stateful(3000,3),
    FreeRewardConfirm=>ActionPolicy {retry:RetryPolicy::Limited(3), ..TRACKED},
    MemoryConfirm=>ActionPolicy {timeout_ms:5000, retry:RetryPolicy::Navigation {fast_retries:3,backoff_ms:6000}, ..STATE},
    CodexRewardSelect=>STATE_RETRY, CodexOpen=>STATE_RETRY, CodexReplace=>STATE_RETRY,
    FlashPresetConfirm=>STATE_RETRY, CopyPresetConfirm=>ActionPolicy::stateful(3000,3),
    CopyPresetSelect=>STATE_RETRY, FlashListRecovery=>STATE_RETRY, BorrowedFlashSkip=>STATE_RETRY,
    ClinicCancel=>dismiss(PROTECTED_DIALOG,&[PageId::Clinic]), DesireReceiptClose=>dismiss(TRACKED,&[PageId::Notice,PageId::ItemReceipt,PageId::DesireReward]), DesireInheritSkip=>STATE_RETRY,
    DesireLeave=>STATE_RETRY, DesireConfirm=>STATE_RETRY, DesireActor=>STATE_RETRY,
    DismissModal=>dismiss(NAV,&[PageId::Confirmation,PageId::NetworkDialog]),
    PopupPreference=>dismiss(STATE,&[PageId::Confirmation,PageId::NetworkDialog]),
    ClinicOpen=>NAV, ClinicSelectPatient=>STATE_RETRY, BattleCardChoice=>STATE_RETRY,
    ExplorationResultContinue=>NAV, CollapseTreat=>NAV, CollapseContinue=>NAV,
    BattleStart=>STATE_RETRY, EnemyInfoClose=>STATE_RETRY, ResetRound=>STATE_RETRY,
    EventCopyReceipt=>TRACKED, MaskConfirm=>TRACKED, MaskEngravingConfirm=>TRACKED,
    GearEngravingConfirm=>TRACKED, RewardReceipt=>TRACKED, CodexFreeClaim=>TRACKED,
    TreasuryPickup=>ActionPolicy {retry:RetryPolicy::Navigation {fast_retries:2,backoff_ms:6000}, ..TRACKED},
    SelectCard=>STATE, Scroll=>STATE, HoldSwipe=>STATE, ReleaseTouch=>STATE,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Completion {
    /// The send is sufficient. No page or transaction postcondition is attached.
    SamePage,
    /// Evidence that the action reached this specific page. Interrupts require an explicit destination.
    Page(PageId),
    OneOf(&'static [PageId]),
    /// A different, confirmed, non-interrupt page.
    Departed,
    /// A different business page or an explicitly linked interrupt page.
    DepartedOr(&'static [PageId]),
    /// A stable fingerprint on the same screen changed after the action.
    BoardChanged,
    /// A different business page or a positively changed same-screen fingerprint.
    Advanced,
    /// Will only accept evidence tagged with the owning transaction and action.
    Receipt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidAction {
    NeedsTransaction,
    DoesNotAcceptTransaction,
    InvalidGesture,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionSpec {
    pub(crate) tag: ActionTag,
    pub(crate) input: InputCommand,
    pub(crate) completion: Completion,
    pub(crate) transaction: Option<TransactionId>,
    pub(crate) reward: Option<crate::reward_flow::RewardFollowup>,
}

impl ActionSpec {
    pub fn input(
        tag: ActionTag,
        target: impl Into<LogicalPoint>,
        completion: Completion,
    ) -> Result<Self, InvalidAction> {
        Self::with_input(tag, InputCommand::Tap(target.into()), completion)
    }

    pub fn with_input(
        tag: ActionTag,
        input: InputCommand,
        completion: Completion,
    ) -> Result<Self, InvalidAction> {
        if tag.policy().receipt != ReceiptPolicy::None || completion == Completion::Receipt {
            return Err(InvalidAction::NeedsTransaction);
        }
        validate_gesture(&input)?;
        Ok(Self {
            tag,
            input,
            completion,
            transaction: None,
            reward: None,
        })
    }

    pub fn transaction(
        tag: ActionTag,
        target: impl Into<LogicalPoint>,
        id: TransactionId,
    ) -> Result<Self, InvalidAction> {
        if tag.policy().receipt == ReceiptPolicy::None {
            return Err(InvalidAction::DoesNotAcceptTransaction);
        }
        let input = InputCommand::Tap(target.into());
        validate_gesture(&input)?;
        Ok(Self {
            tag,
            input,
            completion: Completion::Receipt,
            transaction: Some(id),
            reward: None,
        })
    }

    pub const fn input_command(&self) -> &InputCommand {
        &self.input
    }
    pub const fn completion(&self) -> Completion {
        self.completion
    }
    pub const fn transaction_id(&self) -> Option<TransactionId> {
        self.transaction
    }

    pub const fn tag(&self) -> ActionTag {
        self.tag
    }
    pub const fn policy(&self) -> ActionPolicy {
        self.tag.policy()
    }
}

fn validate_gesture(input: &InputCommand) -> Result<(), InvalidAction> {
    let valid = LogicalPoint::in_bounds;
    let valid = match input {
        InputCommand::Tap(point) => valid(*point),
        InputCommand::Swipe {
            from,
            to,
            path,
            duration_ms,
            ..
        } => *duration_ms > 0 && valid(*from) && valid(*to) && path.iter().copied().all(valid),
        InputCommand::TouchUp | InputCommand::Back => true,
    };
    if valid {
        Ok(())
    } else {
        Err(InvalidAction::InvalidGesture)
    }
}
