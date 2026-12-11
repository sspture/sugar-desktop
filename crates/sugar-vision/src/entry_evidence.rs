use crate::{
    Config, OcrProvider, OcrSite, Pixels, Recognition, Recognizer, Rect, RgbaFrame, entry_ocr,
};
use serde_json::Value;
use sugar_assets::Assets;
use sugar_core::{
    PageId,
    entry::{EntryEvidence, TeamMode},
};

#[derive(Debug)]
pub(crate) struct EntryDetector {
    season_rows: [Vec<[i32; 6]>; 11],
    storage_box: Option<Rect>,
    storage_white: Vec<u8>,
    storage_red: Vec<u8>,
}

pub(crate) fn ocr_difficulty_rows(
    pixels: Pixels<'_>,
    provider: &dyn OcrProvider,
) -> [Option<Vec<u16>>; 11] {
    let mut result = std::array::from_fn(|_| Some(Vec::new()));
    let white = |x, y| {
        pixels
            .absolute(x, y)
            .is_some_and(|rgb| rgb.into_iter().all(|v| v >= 228))
    };
    let mut centers = (140..=585).filter(|&y| {
        [38, 40, 42].into_iter().all(|x| white(x, y))
            && [82, 90, 100]
                .into_iter()
                .filter(|&x| white(x, y - 12) || white(x, y + 12))
                .count()
                >= 2
    });
    let Some(first) = centers.next() else {
        return result;
    };
    let mut last = first;
    for y in centers {
        if y > last + 1 {
            return result;
        }
        last = y;
    }
    let y = (first + last) / 2;
    let area = Rect {
        x: 75,
        y: y - 15,
        w: 34,
        h: 30,
    };
    if let Some(text) = entry_ocr::line(pixels, provider, OcrSite::Difficulty, area)
        && let Some(index) = difficulty_index(&text)
    {
        result[index] = Some(vec![y as u16]);
    }
    result
}

fn difficulty_index(text: &str) -> Option<usize> {
    const LABELS: [&str; 11] = [
        "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI",
    ];
    const FORMS: [&str; 11] = ["Ⅰ", "Ⅱ", "Ⅲ", "Ⅳ", "Ⅴ", "Ⅵ", "Ⅶ", "Ⅷ", "Ⅸ", "Ⅹ", "Ⅺ"];
    LABELS
        .iter()
        .position(|label| *label == text)
        .or_else(|| FORMS.iter().position(|label| *label == text))
}

impl EntryDetector {
    pub(crate) fn new(assets: &Assets) -> Self {
        let season_rows = std::array::from_fn(|index| {
            assets
                .entry()
                .season
                .get(index)
                .and_then(|row| serde_json::from_value(row["points"].clone()).ok())
                .unwrap_or_default()
        });
        let storage = &assets.private().team_storage;
        let storage_box = storage.get("rect").and_then(|value| {
            let [x, y, w, h] = serde_json::from_value::<[i32; 4]>(value.clone()).ok()?;
            Some(Rect { x, y, w, h })
        });
        let masks = storage.get("patterns").unwrap_or(&Value::Null);
        let bits = |label| {
            masks[label]["mask"]
                .as_str()
                .unwrap_or_default()
                .as_bytes()
                .to_vec()
        };
        Self {
            season_rows,
            storage_box,
            storage_white: bits("white"),
            storage_red: bits("red"),
        }
    }

    fn detect_storage(&self, pixels: Pixels<'_>) -> Option<bool> {
        let area = self.storage_box?;
        let crop = pixels.crop(area)?;
        for (available, model) in [(false, &self.storage_red), (true, &self.storage_white)] {
            let count = usize::try_from(area.w.checked_mul(area.h)?).ok()?;
            if model.len() != count || count == 0 {
                continue;
            }
            let allowed = count * 3 / 100;
            let mut missed = 0;
            for (index, &bit) in model.iter().enumerate() {
                let [r, g, b] = crop
                    .rgb(
                        (index % area.w as usize) as i32,
                        (index / area.w as usize) as i32,
                    )
                    .map(i32::from);
                let lit = if available {
                    r.min(g).min(b) >= 145 && r.max(g).max(b) - r.min(g).min(b) <= 50
                } else {
                    r >= 140 && r > g + 35 && r > b + 15
                };
                missed += usize::from(lit != (bit == b'1'));
                if missed > allowed {
                    break;
                }
            }
            if missed <= allowed {
                return Some(available);
            }
        }
        None
    }

    fn difficulty_rows(&self, pixels: Pixels<'_>) -> [Option<Vec<u16>>; 11] {
        std::array::from_fn(|index| {
            let model = &self.season_rows[index];
            if model.is_empty() {
                return None;
            }
            let mut centers = Vec::new();
            for y in 140..=586 {
                let matched = model
                    .iter()
                    .filter(|&&[x, dy, r, g, b, tolerance]| {
                        pixels.absolute(x, y + dy).is_some_and(|value| {
                            value.into_iter().zip([r, g, b]).all(|(actual, expected)| {
                                (i32::from(actual) - expected).abs() <= tolerance
                            })
                        })
                    })
                    .count();
                if matched * 10 >= model.len() * 9 {
                    centers.push(y as u16);
                }
            }
            Some(centers)
        })
    }
}

impl Recognizer<'_> {
    pub fn entry_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
    ) -> EntryEvidence {
        let mut out = EntryEvidence::default();
        let observation = &result.frame;
        if !observation.known
            || observation.incomplete
            || observation
                .markers
                .get("networkRetry")
                .and_then(Value::as_bool)
                == Some(true)
        {
            return out;
        }
        let pixels = self.rule_pixels(image, result);
        let mut eval = self.rule_eval(pixels, config);
        match PageId::from_raw(observation.page_id) {
            Some(PageId::Formation) => {
                out.mode = match eval.probe("判据_编队卡厄思模式", &[]) {
                    Some(0) => Some(TeamMode::Normal),
                    Some(1) => Some(TeamMode::Nightmare),
                    _ => None,
                };
                out.mode_phase = eval
                    .probe("判据_编队卡厄思模式相位", &[])
                    .and_then(|value| u8::try_from(value).ok())
                    .filter(|phase| *phase <= 1);
                out.mode_unavailable = observation
                    .markers
                    .get("teamModeUnavailable")
                    .and_then(Value::as_bool)
                    == Some(true);
                out.team_ready = observation
                    .markers
                    .get("teamEntryReady")
                    .and_then(Value::as_bool)
                    == Some(true);
                out.team_storage = if config.locale.as_deref() == Some("zh-TW")
                    && self.rule_mask(pixels, "teamStorageWhiteTW", 220, true)
                {
                    Some(true)
                } else {
                    self.entry_detector().detect_storage(pixels)
                };
            }
            Some(PageId::NightmarePrompt) => {
                out.nightmare_checked = match eval.probe("判据_噩梦模式不再显示", &[]) {
                    Some(0) => Some(false),
                    Some(1) => Some(true),
                    _ => None,
                };
                out.nightmare_confirm_ready = [(1100, 645), (1160, 640), (1160, 672), (1215, 648)]
                    .into_iter()
                    .all(|(x, y)| {
                        pixels.absolute(x, y).is_some_and(|[red, green, blue]| {
                            red >= 140
                                && blue >= 195
                                && red.saturating_sub(green) >= 35
                                && blue.saturating_sub(green) >= 60
                        })
                    });
            }
            Some(PageId::SeasonList) => {
                out.season_rows = self.entry_detector().difficulty_rows(pixels)
            }
            _ => {}
        }
        out
    }
}
