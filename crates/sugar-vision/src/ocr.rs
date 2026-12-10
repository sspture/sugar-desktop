use crate::{Crop, Pixels, Rect};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const CODEX_CONFIRMATION: Rect = Rect {
    x: 300,
    y: 160,
    w: 680,
    h: 390,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrSite {
    CrystalDialog,
    CodexConfirmation,
    MaskEngravingReceipt,
    EventTitle,
    EventHeader,
    EventChoiceText,
    FreeEquipmentRefresh,
    EquipmentRefineButton,
    S5BossTitle,
    MemoryTitle,
    MemoryRefreshCount,
    ShopCredits,
    ShopFreeRefreshCount,
    S1TabooTitle,
    AffixTag,
    CodexStorage,
    EntryTitle,
    EntryList,
    Difficulty,
    DestinyTitle,
    ItemTitle,
    ShopCardTitle,
    ShopGearTitle,
    ItemEffect,
    GearMarkEffect,
    GearMarkEffectRaw,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    /// Left, top, right, bottom relative to the crop. Event titles can omit boxes.
    pub rect: Option<[f64; 4]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OcrResult {
    Text(Vec<OcrLine>),
    Number(u32),
}

pub trait OcrProvider {
    fn available(&self) -> bool {
        true
    }

    fn recognize(&self, site: OcrSite, crop: Crop<'_>) -> Option<OcrResult>;

    fn supports(&self, _site: OcrSite) -> bool {
        self.available()
    }

    fn clear_cache(&self) {}
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct StubOcr(pub BTreeMap<OcrSite, OcrResult>);

impl OcrProvider for StubOcr {
    fn supports(&self, site: OcrSite) -> bool {
        self.0.contains_key(&site)
    }

    fn recognize(&self, site: OcrSite, _: Crop<'_>) -> Option<OcrResult> {
        self.0.get(&site).cloned()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum OcrProbe {
    CrystalDialog(Rect),
    CodexConfirmation,
    MaskEngravingReceipt(Rect),
    EventTitle(Rect),
    FreeEquipmentRefresh,
    S5BossTitle { center: i32 },
    MemoryTitle { page: u16, index: u8 },
    MemoryRefreshCount { index: u8 },
    ShopCredits(Rect),
    S1TabooTitle(Rect),
}

impl OcrProbe {
    pub fn area(self) -> Option<(OcrSite, Rect)> {
        let area = |x, y, w, h| Rect { x, y, w, h };
        Some(match self {
            Self::CrystalDialog(rect) => (OcrSite::CrystalDialog, rect),
            Self::CodexConfirmation => (OcrSite::CodexConfirmation, CODEX_CONFIRMATION),
            Self::MaskEngravingReceipt(rect) => (OcrSite::MaskEngravingReceipt, rect),
            Self::EventTitle(rect) => (OcrSite::EventTitle, rect),
            Self::FreeEquipmentRefresh => (OcrSite::FreeEquipmentRefresh, area(96, 610, 900, 100)),
            Self::S5BossTitle { center } if (82..=1198).contains(&center) => {
                (OcrSite::S5BossTitle, area(center - 82, 495, 164, 31))
            }
            Self::MemoryTitle { page: 30, .. } => (OcrSite::MemoryTitle, area(204, 182, 185, 29)),
            Self::MemoryTitle {
                page: 60 | 63,
                index,
            } if index <= 2 => {
                let Self::MemoryTitle { page, .. } = self else {
                    unreachable!()
                };
                (
                    OcrSite::MemoryTitle,
                    area(
                        248 + 322 * i32::from(index),
                        if page == 63 { 192 } else { 160 },
                        185,
                        29,
                    ),
                )
            }
            Self::MemoryRefreshCount { index } if index <= 2 => (
                OcrSite::MemoryRefreshCount,
                area(408 + 322 * i32::from(index), 579, 44, 32),
            ),
            Self::ShopCredits(rect) => (OcrSite::ShopCredits, rect),
            Self::S1TabooTitle(rect) => (OcrSite::S1TabooTitle, rect),
            _ => return None,
        })
    }

    /// Called after the visual recognizer has established the relevant foreground and
    /// the original optional OCR fallback is eligible.
    pub fn read(self, pixels: Pixels<'_>, provider: &dyn OcrProvider) -> Option<OcrResult> {
        let (site, rect) = self.area()?;
        let result = provider.recognize(site, pixels.crop(rect)?)?;
        match (&result, site) {
            (OcrResult::Number(_), OcrSite::MemoryRefreshCount | OcrSite::ShopCredits) => {
                Some(result)
            }
            (OcrResult::Number(_), _) | (_, OcrSite::MemoryRefreshCount | OcrSite::ShopCredits) => {
                None
            }
            _ => Some(result),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_BYTES, RgbaFrame, Rotation};

    #[test]
    fn each_provider_site_can_receive_the_same_stub_as_python() {
        let frame = RgbaFrame::new(vec![255; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let rect = Rect {
            x: 200,
            y: 100,
            w: 120,
            h: 35,
        };
        let probes = [
            OcrProbe::CodexConfirmation,
            OcrProbe::MaskEngravingReceipt(rect),
            OcrProbe::EventTitle(rect),
            OcrProbe::FreeEquipmentRefresh,
            OcrProbe::S5BossTitle { center: 460 },
            OcrProbe::MemoryTitle { page: 60, index: 1 },
            OcrProbe::MemoryRefreshCount { index: 1 },
            OcrProbe::ShopCredits(rect),
            OcrProbe::S1TabooTitle(rect),
        ];
        let text = OcrResult::Text(vec![OcrLine {
            text: "离线回放".into(),
            rect: None,
        }]);
        let stub = StubOcr(
            probes
                .iter()
                .map(|p| {
                    let (site, _) = p.area().unwrap();
                    let answer = match site {
                        OcrSite::MemoryRefreshCount | OcrSite::ShopCredits => OcrResult::Number(0),
                        _ => text.clone(),
                    };
                    (site, answer)
                })
                .collect(),
        );
        assert_eq!(stub.0.len(), 9);
        for probe in probes {
            assert_eq!(
                probe.read(pixels, &stub),
                Some(stub.0[&probe.area().unwrap().0].clone())
            );
            assert_eq!(probe.read(pixels, &StubOcr::default()), None);
        }
    }
}
