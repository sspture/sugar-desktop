//! Translate vision's wire output before handing it to the pure engine.
use crate::Observation;
use sugar_core::{
    BoardFingerprint, CrystalSpend, FrameFlags, FrameQuality, FrameSnapshot, MotionFingerprint,
    PageId, ReceiptEvidence, Rotation,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FrameEvidence {
    pub board: Option<BoardFingerprint>,
    pub motion: Option<MotionFingerprint>,
    pub receipt: Option<ReceiptEvidence>,
    pub crystal_spend: Option<CrystalSpend>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotError {
    UnsupportedPage(u16),
    InvalidRotation(u8),
    InvalidMarker(&'static str),
}

impl Observation {
    pub fn to_snapshot(
        &self,
        sequence: u64,
        evidence: FrameEvidence,
    ) -> Result<FrameSnapshot, SnapshotError> {
        let page =
            PageId::from_raw(self.page_id).ok_or(SnapshotError::UnsupportedPage(self.page_id))?;
        let rotation = match self.rotation {
            Some(0) => Some(Rotation::Normal),
            Some(1) => Some(Rotation::Reversed),
            None => None,
            Some(value) => return Err(SnapshotError::InvalidRotation(value)),
        };
        let flag = |name| match self.markers.get(name) {
            None => Ok(false),
            Some(value) => value.as_bool().ok_or(SnapshotError::InvalidMarker(name)),
        };
        let flags = FrameFlags {
            network_retry: flag("networkRetry")?,
            overlay_incomplete: flag("overlayIncomplete")?,
            blank_flash: flag("blankFlash")?,
            startup_season_observation: flag("startupSeasonObservation")?,
            route_survey_exit: false,
            crystal_spend: evidence.crystal_spend,
            loop_fingerprint: None,
        };
        let quality = if self.incomplete || flags.overlay_incomplete {
            FrameQuality::Incomplete
        } else if self.known && page != PageId::Unknown {
            FrameQuality::Known
        } else {
            FrameQuality::Unknown
        };
        Ok(FrameSnapshot {
            sequence,
            page,
            subtype: self.subtype,
            rotation,
            flags,
            quality,
            board: evidence.board,
            motion: evidence.motion,
            receipt: if quality == FrameQuality::Known {
                evidence.receipt
            } else {
                None
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, json};
    use sugar_core::{ActionTag, TransactionId};

    #[test]
    fn unreliable_frame_cannot_supply_receipt() {
        let mut markers = Map::new();
        markers.insert("overlayIncomplete".into(), json!(true));
        let mut observation = Observation {
            page_id: 71,
            subtype: None,
            rotation: Some(0),
            known: true,
            incomplete: false,
            markers,
        };
        let evidence = FrameEvidence {
            receipt: Some(ReceiptEvidence {
                transaction: TransactionId(1),
                action: ActionTag::ClinicConfirm,
            }),
            ..FrameEvidence::default()
        };
        let snapshot = observation.to_snapshot(3, evidence).unwrap();
        assert_eq!(snapshot.page, PageId::CardDetail);
        assert_eq!(snapshot.quality, FrameQuality::Incomplete);
        assert_eq!(snapshot.receipt, None);
        observation
            .markers
            .insert("overlayIncomplete".into(), json!("false"));
        assert_eq!(
            observation.to_snapshot(4, evidence),
            Err(SnapshotError::InvalidMarker("overlayIncomplete"))
        );
    }
}
