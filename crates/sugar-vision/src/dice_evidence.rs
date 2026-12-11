//! Fixed-color dice evidence used only by M3; it does not change the M1 recognizer.
use crate::{Color, ColorOrder, ColorPoint, Pixels};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sugar_assets::PrivateScenes;
use sugar_core::{
    LogicalPoint, PageId,
    dice::{DiceEvidence, DiceStage},
};

#[derive(Debug)]
struct Stage {
    id: DiceStage,
    point: LogicalPoint,
    groups: Vec<Vec<ColorPoint>>,
}

#[derive(Debug)]
pub struct DiceDetector(Vec<Stage>);

impl DiceDetector {
    pub fn compile(private: &PrivateScenes) -> Result<Self> {
        let flow = &private.dice_flow;
        let order = match flow.get("colorOrder").and_then(Value::as_str) {
            Some("BGR") => ColorOrder::Bgr,
            Some("RGB") => ColorOrder::Rgb,
            _ => anyhow::bail!("unknown diceFlow color order"),
        };
        let points = flow.get("points").context("diceFlow points")?;
        let stages = [
            (
                DiceStage::InsufficientHourglass,
                "insufficient",
                "insufficientCancel",
            ),
            (DiceStage::ConfirmReroll, "confirm", "cancel"),
            (DiceStage::Result, "reroll", "continue"),
        ];
        let mut output = Vec::with_capacity(stages.len());
        for (id, key, point_key) in stages {
            let raw: [u16; 2] = serde_json::from_value(points[point_key].clone())?;
            let point = LogicalPoint(raw);
            ensure!(
                point.in_bounds(),
                "diceFlow point {point_key} out of bounds"
            );
            let rows = flow
                .get(key)
                .and_then(Value::as_array)
                .with_context(|| format!("diceFlow {key}"))?;
            let groups = rows
                .iter()
                .map(|row| {
                    let samples: Vec<(i32, i32, String)> = serde_json::from_value(row.clone())?;
                    ensure!(!samples.is_empty(), "empty diceFlow {key} sample");
                    samples
                        .into_iter()
                        .map(|(x, y, raw)| {
                            ensure!(
                                (0..1280).contains(&x) && (0..720).contains(&y),
                                "diceFlow sample outside frame"
                            );
                            Ok(ColorPoint {
                                x,
                                y,
                                color: Color::parse(&raw, order)?,
                            })
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .collect::<Result<Vec<_>>>()?;
            ensure!(!groups.is_empty(), "empty diceFlow {key}");
            output.push(Stage { id, point, groups });
        }
        Ok(Self(output))
    }

    pub fn is_crystal_recharge(&self, pixels: Pixels<'_>) -> bool {
        self.0
            .iter()
            .any(|stage| stage.id == DiceStage::InsufficientHourglass && stage.matches(pixels))
    }

    pub fn read(
        &self,
        pixels: Pixels<'_>,
        page: PageId,
        linked_dice: bool,
        network_retry: bool,
    ) -> DiceEvidence {
        let matched = if !network_retry
            && (matches!(
                page,
                PageId::Confirmation | PageId::NetworkDialog | PageId::Dice
            ) || linked_dice
                && matches!(page, PageId::Story | PageId::Unknown | PageId::Notice))
        {
            self.0.iter().find(|stage| stage.matches(pixels))
        } else {
            None
        };
        DiceEvidence {
            stage: matched.map(|stage| stage.id),
            point: matched.and_then(|stage| {
                (stage.id != DiceStage::InsufficientHourglass || recharge_cancel_visible(pixels))
                    .then_some(stage.point)
            }),
            linked_dice,
        }
    }
}

impl Stage {
    fn matches(&self, pixels: Pixels<'_>) -> bool {
        self.groups.iter().any(|group| {
            group.iter().all(|test| {
                pixels
                    .absolute(test.x, test.y)
                    .is_some_and(|rgb| test.color.matches(rgb, 1.0))
            })
        })
    }
}

pub(crate) fn recharge_dialog_visible(pixels: Pixels<'_>) -> bool {
    // The full-width charge panel has bright inner edges and two horizontal rules.
    [(235, 120), (1045, 120), (235, 450), (1045, 450)]
        .into_iter()
        .all(|(x, y)| {
            pixels
                .absolute(x, y)
                .is_some_and(|rgb| rgb.into_iter().all(|v| v >= 215))
        })
        && [(220, 120), (1060, 120), (220, 450), (1060, 450)]
            .into_iter()
            .all(|(x, y)| {
                pixels
                    .absolute(x, y)
                    .is_some_and(|rgb| rgb.into_iter().all(|v| v <= 165))
            })
        && [(248, 166), (1030, 166), (248, 336), (1030, 336)]
            .into_iter()
            .all(|(x, y)| {
                pixels
                    .absolute(x, y)
                    .is_some_and(|rgb| rgb.into_iter().all(|v| (130..=218).contains(&v)))
            })
}

pub(crate) fn recharge_cancel_visible(pixels: Pixels<'_>) -> bool {
    [(328, 570), (627, 570)].into_iter().all(|(x, y)| {
        pixels
            .absolute(x, y)
            .is_some_and(|rgb| rgb.into_iter().all(|v| v >= 225))
    }) && [(267, 560), (274, 567), (286, 562), (267, 581)]
        .into_iter()
        .all(|(x, y)| {
            pixels
                .absolute(x, y)
                .is_some_and(|rgb| rgb.into_iter().all(|v| v <= 165))
        })
}
