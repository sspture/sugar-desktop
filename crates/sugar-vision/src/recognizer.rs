use crate::{
    Color, ColorOrder, Glyph, GridModels, MaskPoint, OcrProbe, OcrProvider, OcrResult, Pixels,
    Rect, RgbaFrame, Rotation, Search,
    auxiliary::{codex_affixes, codex_storage, route_link, route_node, route_reward, route_upper},
    program::{Eval, Program},
    safety::gold_flash,
    similarity,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::{ops::Deref, sync::Arc};
use sugar_assets::Assets;
use sugar_core::CrystalSpend;

#[derive(Clone, Debug, Deserialize, Default)]
pub struct Config {
    #[serde(rename = "采集语言")]
    pub locale: Option<String>,
    #[serde(rename = "赛季专属")]
    pub season: Option<i64>,
    #[serde(rename = "开启模式卡厄思")]
    pub farming_mode: bool,
    #[serde(rename = "region", default)]
    pub region: u8,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    #[serde(rename = "pageId")]
    pub page_id: u16,
    pub subtype: Option<u16>,
    pub rotation: Option<u8>,
    pub known: bool,
    pub incomplete: bool,
    pub markers: Map<String, Value>,
}

pub struct Recognition {
    pub frame: Observation,
    pub proof: Option<String>,
    pub missing: BTreeSet<String>,
    pub(crate) crystal_spend: Option<CrystalSpend>,
    pub(crate) title: String,
    pub(crate) sampled_rotation: Rotation,
}

impl Recognition {
    fn page(id: u16, subtype: Option<u16>, pixels: Pixels<'_>, title: &str, proof: &str) -> Self {
        Self {
            frame: Observation {
                page_id: id,
                subtype,
                rotation: None,
                known: true,
                incomplete: false,
                markers: Map::new(),
            },
            proof: (!proof.is_empty()).then(|| proof.to_owned()),
            title: title.to_owned(),
            missing: BTreeSet::new(),
            crystal_spend: None,
            sampled_rotation: pixels.rotation,
        }
    }

    fn unknown(pixels: Pixels<'_>, incomplete: bool, proof: &str) -> Self {
        let mut result = Self::page(5, None, pixels, "未知界面", proof);
        result.frame.known = false;
        result.frame.incomplete = incomplete;
        result
    }

    fn mark(mut self, key: &str, val: Value) -> Self {
        self.frame.markers.insert(key.to_owned(), val);
        self
    }

    fn overlay_incomplete(&self) -> bool {
        self.frame.markers.contains_key("overlayIncomplete")
    }

    fn weak_fate(&self) -> bool {
        self.frame.page_id == 25
            && self
                .proof
                .as_ref()
                .is_some_and(|p| p.starts_with("rule-source:"))
    }
}

enum RecognitionAssets<'a> {
    Borrowed(&'a Assets),
    Shared(Arc<Assets>),
}

impl Deref for RecognitionAssets<'_> {
    type Target = Assets;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(assets) => assets,
            Self::Shared(assets) => assets,
        }
    }
}

pub struct Recognizer<'a> {
    assets: RecognitionAssets<'a>,
    exclusion: Option<Rect>,
    program: Program,
    models: GridModels,
    masks: BTreeMap<String, Vec<MaskPoint>>,
    literals: BTreeMap<String, Vec<Vec<i32>>>,
    dice: Option<crate::dice_evidence::DiceDetector>,
    entry: crate::entry_evidence::EntryDetector,
    event_ocr: crate::m3_evidence::EventOcrCatalog,
    item_catalog: crate::item_ocr::ItemCatalog,
    power: Option<crate::power_evidence::PowerDetector>,
}

#[derive(Default)]
pub struct Session {
    rotation: Option<Rotation>,
    weak_fate: Option<(Rotation, u64)>,
    frame_serial: u64,
    rotation_probe: Option<(u16, Option<u16>, Rotation, u64)>,
}

impl Session {
    pub const fn confirmed_rotation(&self) -> Option<Rotation> {
        self.rotation
    }
}

fn mask_points(rows: &[Vec<i32>]) -> Result<Vec<MaskPoint>> {
    rows.iter()
        .map(|row| match row.as_slice() {
            [x, y, on] | [x, y, on, _] => Ok(MaskPoint {
                x: *x,
                y: *y,
                on: *on == 1,
                cut: row.get(3).copied().map(u8::try_from).transpose()?,
            }),
            _ => anyhow::bail!("invalid mask sample"),
        })
        .collect()
}

fn mask_array<const N: usize>(rows: [[i32; 3]; N]) -> [MaskPoint; N] {
    rows.map(|[x, y, on]| MaskPoint {
        x,
        y,
        on: on == 1,
        cut: None,
    })
}

fn rgb_is(pixels: Pixels<'_>, x: i32, y: i32, condition: impl Fn([i16; 3]) -> bool) -> bool {
    pixels
        .absolute(x, y)
        .is_some_and(|rgb| condition(rgb.map(i16::from)))
}

fn colors(
    pixels: Pixels<'_>,
    points: impl IntoIterator<Item = [i32; 6]>,
    dx: i32,
    dy: i32,
) -> Option<bool> {
    for [x, y, r, g, b, t] in points {
        let rgb = pixels.absolute(x + dx, y + dy)?;
        if rgb
            .into_iter()
            .map(i32::from)
            .zip([r, g, b])
            .any(|(a, b)| (a - b).abs() > t)
        {
            return Some(false);
        }
    }
    Some(true)
}

pub(crate) fn layout(pixels: Pixels<'_>, points: &[MaskPoint], guard: &[[i32; 6]]) -> bool {
    let Some(first) = points.first() else {
        return false;
    };
    for score in 0_i32..=16 {
        for dx in -8_i32..=8 {
            for dy in -8_i32..=8 {
                if dx.abs() + dy.abs() != score {
                    continue;
                }
                if !rgb_is(pixels, first.x + dx, first.y + dy, |rgb| {
                    (rgb.into_iter().min().unwrap() >= i16::from(first.cut.unwrap_or(205)))
                        == first.on
                }) && pixels.absolute(first.x + dx, first.y + dy).is_some()
                {
                    continue;
                }
                if pixels.mask(points, 205, dx, dy, true)
                    && colors(pixels, guard.iter().copied(), dx, dy) == Some(true)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn rgb_orange([r, g, b]: [i16; 3]) -> bool {
    r > 190 && (75..=190).contains(&g) && b < 100
}

fn array_num(value: &Value, index: usize) -> i32 {
    value[index]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .expect("validated visual asset")
}

fn rect(value: &Value) -> Rect {
    Rect {
        x: array_num(value, 0),
        y: array_num(value, 1),
        w: array_num(value, 2),
        h: array_num(value, 3),
    }
}

impl Recognizer<'static> {
    pub fn from_shared(assets: Arc<Assets>, exclusion: Option<Rect>) -> Result<Self> {
        Self::compile(RecognitionAssets::Shared(assets), exclusion)
    }
}

impl<'a> Recognizer<'a> {
    pub fn new(assets: &'a Assets, exclusion: Option<Rect>) -> Result<Self> {
        Self::compile(RecognitionAssets::Borrowed(assets), exclusion)
    }

    fn compile(source: RecognitionAssets<'a>, exclusion: Option<Rect>) -> Result<Self> {
        let assets = &*source;
        let models = GridModels::compile(assets.models())?;
        let literals: BTreeMap<String, Vec<Vec<i32>>> =
            serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/patterns.json")))?;
        let mut masks = BTreeMap::new();
        for (name, rows) in &assets.entry().patterns {
            if name == "checkpointFourNodeColors" {
                continue;
            }
            let rows = rows
                .iter()
                .map(|v| serde_json::from_value(v.clone()))
                .collect::<Result<Vec<_>, _>>()?;
            masks.insert(
                name.clone(),
                mask_points(&rows).with_context(|| name.clone())?,
            );
        }
        for (name, rows) in &literals {
            if rows.iter().all(|r| r.len() <= 4) {
                masks.insert(name.clone(), mask_points(rows)?);
            }
        }
        let safety_skip = ["SAFETY_SKIP_CURRENT", "SAFETY_SKIP_LEGACY"].map(|name| {
            masks
                .get(name)
                .filter(|points| !points.is_empty())
                .cloned()
                .with_context(|| {
                    format!("缺少本地识别资料 {name}。请按 README 准备已获准使用的资料后重新编译。")
                })
        });
        let [current, legacy] = safety_skip;
        let safety_skip = [current?, legacy?];
        let program = Program::compile(assets.scenes(), 1.0, exclusion, safety_skip)?;
        let dice = crate::dice_evidence::DiceDetector::compile(assets.private()).ok();
        let entry = crate::entry_evidence::EntryDetector::new(assets);
        let item_catalog = crate::item_ocr::ItemCatalog::new(assets);
        let event_ocr = crate::m3_evidence::EventOcrCatalog::new(assets);
        let power = crate::power_evidence::PowerDetector::compile(assets).ok();
        Ok(Self {
            assets: source,
            exclusion,
            program,
            models,
            masks,
            literals,
            dice,
            entry,
            event_ocr,
            item_catalog,
            power,
        })
    }

    fn points(&self, name: &str) -> &[MaskPoint] {
        self.masks.get(name).map(Vec::as_slice).unwrap_or_default()
    }

    fn mask(&self, pixels: Pixels<'_>, name: &str, cut: u8, strict: bool) -> bool {
        pixels.mask(self.points(name), cut, 0, 0, strict)
    }

    fn defined_colors(&self, name: &str) -> Vec<[i32; 6]> {
        self.literals[name]
            .iter()
            .map(|v| v.as_slice().try_into().expect("six color components"))
            .collect()
    }

    pub fn read(
        &self,
        image: &RgbaFrame,
        session: &mut Session,
        config: &Config,
        ocr: &dyn OcrProvider,
    ) -> Recognition {
        self.read_with_rotation_policy(image, session, config, ocr, false)
    }

    /// Keep a confirmed runtime orientation until two consecutive, complete
    /// frames identify the same page from the opposite orientation.
    pub fn read_live(
        &self,
        image: &RgbaFrame,
        session: &mut Session,
        config: &Config,
        ocr: &dyn OcrProvider,
    ) -> Recognition {
        self.read_with_rotation_policy(image, session, config, ocr, true)
    }

    fn read_with_rotation_policy(
        &self,
        image: &RgbaFrame,
        session: &mut Session,
        config: &Config,
        ocr: &dyn OcrProvider,
        verify_rotation_change: bool,
    ) -> Recognition {
        session.frame_serial += 1;
        let previous_probe = session.rotation_probe.take();
        let original = session.rotation.unwrap_or(Rotation::Normal);
        let detect = |rotation| {
            let pixels = image.view(rotation, self.exclusion);
            if verify_rotation_change {
                if self
                    .dice_detector()
                    .is_some_and(|dice| dice.is_crystal_recharge(pixels))
                {
                    return Recognition::page(
                        39,
                        Some(12),
                        pixels,
                        "时之发条充能",
                        "crystal-recharge-fixed-icons",
                    );
                }
                if crate::dice_evidence::recharge_dialog_visible(pixels)
                    && ocr.supports(crate::OcrSite::CrystalDialog)
                    && let Some(lines) = crate::crystal_evidence::read(pixels, ocr)
                    && let Some(crystal) = crate::crystal_evidence::classify(&lines).crystal
                {
                    let mut result = Recognition::page(
                        39,
                        Some(12),
                        pixels,
                        "时之发条充能",
                        "crystal-recharge-ocr",
                    );
                    result.crystal_spend =
                        Some(if crate::dice_evidence::recharge_cancel_visible(pixels) {
                            crystal
                        } else {
                            CrystalSpend::ConfirmOnly
                        });
                    return result;
                }
                if Self::extra_reward_disabled(pixels) {
                    return Recognition::page(
                        2,
                        None,
                        pixels,
                        "战利品验证卡领取确认",
                        "extra-reward-disabled",
                    )
                    .mark("extraReward", json!(true))
                    .mark("extraRewardUnavailable", json!(true));
                }
            }
            self.read_direction(pixels, config, ocr)
        };
        let mut result = detect(original);
        if result.overlay_incomplete() {
            return result;
        }
        if session.rotation.is_none() && result.weak_fate() {
            let other = detect(original.other());
            if other.proof.as_deref() == Some("own-entry-foreground")
                && other.frame.markers.get("battleCardChoice") == Some(&Value::Bool(true))
            {
                result = other;
            } else {
                if other.overlay_incomplete() {
                    return other;
                }
                let conflict =
                    other.frame.incomplete || other.frame.known && other.frame.page_id != 1;
                if let Some(unsettled) =
                    self.weak_result(image, session, original, original, conflict)
                {
                    return unsettled;
                }
            }
        }
        if !result.frame.known || result.frame.page_id == 1 {
            let other = detect(original.other());
            if other.frame.known && other.frame.page_id != 1 {
                if verify_rotation_change && session.rotation.is_some() {
                    let complete = result.frame.page_id == 5
                        && !result.frame.incomplete
                        && !other.frame.incomplete
                        && !other.overlay_incomplete()
                        && !other.weak_fate();
                    if !complete {
                        return result;
                    }
                    let candidate = (other.frame.page_id, other.frame.subtype, original.other());
                    let (page, subtype, rotation) = candidate;
                    if previous_probe != Some((page, subtype, rotation, session.frame_serial - 1)) {
                        session.rotation_probe =
                            Some((page, subtype, rotation, session.frame_serial));
                        return result;
                    }
                }
                if session.rotation.is_none()
                    && other.weak_fate()
                    && let Some(unsettled) = self.weak_result(
                        image,
                        session,
                        original.other(),
                        original,
                        result.frame.incomplete,
                    )
                {
                    return unsettled;
                }
                result = other;
            } else if !result.frame.known && other.overlay_incomplete() {
                return other;
            }
        }
        if result.frame.known && result.frame.page_id != 1 {
            result.frame.rotation = Some(result.sampled_rotation.id());
            session.rotation = Some(result.sampled_rotation);
            if matches!(result.frame.page_id, 8 | 9) {
                self.notice(
                    image.view(result.sampled_rotation, self.exclusion),
                    &mut result,
                );
            }
        }
        result
    }

    fn weak_result(
        &self,
        image: &RgbaFrame,
        session: &mut Session,
        found: Rotation,
        original: Rotation,
        conflict: bool,
    ) -> Option<Recognition> {
        if !conflict
            && session.weak_fate.replace((found, session.frame_serial))
                == Some((found, session.frame_serial - 1))
        {
            return None;
        }
        let mut result = Recognition::unknown(
            image.view(original, self.exclusion),
            true,
            if conflict {
                "ambiguous-rotation"
            } else {
                "weak-rotation-pending"
            },
        );
        result.frame.rotation = Some(original.id());
        Some(result)
    }

    pub(crate) fn power_detector(&self) -> Option<&crate::power_evidence::PowerDetector> {
        self.power.as_ref()
    }
    pub(crate) fn opposite_pixels<'b>(
        &self,
        image: &'b RgbaFrame,
        result: &Recognition,
    ) -> Pixels<'b> {
        image.view(result.sampled_rotation.other(), self.exclusion)
    }

    pub(crate) fn entry_detector(&self) -> &crate::entry_evidence::EntryDetector {
        &self.entry
    }

    pub(crate) fn dice_detector(&self) -> Option<&crate::dice_evidence::DiceDetector> {
        self.dice.as_ref()
    }

    pub(crate) fn rule_models(&self) -> &GridModels {
        &self.models
    }

    pub(crate) fn item_reader<'r>(
        &'r self,
        provider: Option<&'r dyn OcrProvider>,
        config: &Config,
    ) -> Option<crate::item_ocr::ItemReader<'r>> {
        crate::item_ocr::ItemReader::new(&self.item_catalog, provider, config.locale.as_deref())
    }

    pub(crate) fn event_ocr_catalog(&self) -> &crate::m3_evidence::EventOcrCatalog {
        &self.event_ocr
    }

    pub(crate) fn rule_assets(&self) -> &Assets {
        &self.assets
    }
    pub(crate) fn rule_pixels<'b>(&self, image: &'b RgbaFrame, result: &Recognition) -> Pixels<'b> {
        image.view(result.sampled_rotation, self.exclusion)
    }
    pub(crate) fn rule_eval<'b>(&'b self, pixels: Pixels<'b>, config: &'b Config) -> Eval<'b> {
        Eval::new(pixels, &self.program, &self.models, &self.assets, config)
    }
    pub(crate) fn rule_mask(&self, pixels: Pixels<'_>, name: &str, cut: u8, strict: bool) -> bool {
        self.mask(pixels, name, cut, strict)
    }
    pub(crate) fn rule_checkpoint(&self, pixels: Pixels<'_>, eval: &mut Eval<'_>) -> Option<i32> {
        if pixels
            .crop(Rect {
                x: 96,
                y: 567,
                w: 32,
                h: 64,
            })
            .is_some()
        {
            return eval.probe("判据_检查点进度", &[]);
        }
        let stage = eval.unhidden_checkpoint()?;
        if stage != 0 {
            return Some(stage);
        }
        let points = self
            .assets
            .entry()
            .patterns
            .get("checkpointFourNodeColors")?
            .iter()
            .map(|v| serde_json::from_value::<[i32; 6]>(v.clone()).ok())
            .collect::<Option<Vec<_>>>()?;
        if !colors(pixels, points, 0, 0)? {
            return Some(-1);
        }
        let mut peaks = Vec::new();
        for y in 653..691 {
            let a = pixels.absolute(162, y)?.map(i16::from);
            let b = pixels.absolute(168, y)?.map(i16::from);
            let [r, g, blue] = std::array::from_fn(|i| a[i] - b[i]);
            peaks.push(if blue >= 25 && g >= 15 && blue - r >= 18 {
                blue
            } else {
                0
            });
        }
        let maxima = peaks
            .windows(3)
            .enumerate()
            .filter_map(|(i, w)| (w[1] > w[0] && w[1] >= w[2]).then_some(i))
            .collect::<Vec<_>>();
        Some(
            if maxima.len() >= 5 && maxima.windows(2).all(|r| (4..=6).contains(&(r[1] - r[0]))) {
                1
            } else {
                -1
            },
        )
    }
    pub(crate) fn rule_safety_shop(&self, pixels: Pixels<'_>) -> Option<bool> {
        let spec = &self.assets.private().safety_shop_title;
        let shape = Glyph::sample(pixels, rect(&spec["rect"]), |rgb| {
            let low = rgb.into_iter().min().unwrap();
            low >= 210 && rgb.into_iter().max().unwrap() - low < 35
        })?;
        if shape.ink_count() == 0 {
            return Some(false);
        }
        spec["glyphs"]
            .as_array()?
            .iter()
            .filter_map(Glyph::from_json)
            .any(|glyph| similarity(&shape, &glyph, 0.88, 0.06) >= 0.88)
            .then_some(true)
    }

    /// Only probes edges and node types reachable from the first positively identified origin.
    pub fn route_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        generation: u64,
    ) -> Option<sugar_core::route_map::MapEvidence> {
        use sha2::{Digest, Sha256};
        use sugar_core::{
            BoardFingerprint,
            route_map::{MapEvidence, MapTile, NodePosition, RouteNode, RouteReward},
        };
        if result.frame.page_id != 17 || !result.frame.known || result.frame.incomplete {
            return None;
        }
        let pixels = image.view(result.sampled_rotation, self.exclusion);
        let mut hash = Sha256::new();
        hash.update([pixels.rotation.id()]);
        hash.update(generation.to_le_bytes());
        let fingerprint = [
            Rect {
                x: 0,
                y: 440,
                w: 470,
                h: 245,
            },
            Rect {
                x: 618,
                y: 164,
                w: 21,
                h: 11,
            },
        ]
        .into_iter()
        .all(|rect| {
            let Some(crop) = pixels.crop(rect) else {
                return false;
            };
            for y in 0..rect.h {
                for x in 0..rect.w {
                    hash.update(crop.rgb(x, y));
                }
            }
            true
        })
        .then(|| {
            let mut bytes = [0; 8];
            bytes.copy_from_slice(&hash.finalize()[..8]);
            BoardFingerprint(u64::from_le_bytes(bytes))
        });
        let mut eval = Eval::new(pixels, &self.program, &self.models, &self.assets, config);
        let mut evidence = MapEvidence::default();
        evidence.fingerprint = fingerprint;
        evidence.generation = generation;
        evidence.upper = route_upper(pixels).map(|up| up == 1);
        'origin: for col in 1..=4 {
            for row in 1..=5 {
                let point = NodePosition::new(row, col).expect("route dimensions");
                let val = eval
                    .probe(
                        "判据_分路起点",
                        &[i32::from(point.phase()), i32::from(row), i32::from(col)],
                    )
                    .map(|v| v == 1);
                evidence.set_origin(point, val);
                if val == Some(true) {
                    break 'origin;
                }
            }
        }
        let Some(origin) = evidence.origin() else {
            return Some(evidence);
        };
        let phase = i32::from(origin.phase());
        let row = i32::from(origin.row());
        let col = i32::from(origin.column());
        let routes = self.assets.routes();
        for to_row in 1..=5 {
            let to = NodePosition::new(to_row, origin.column() + 1).expect("route dimensions");
            let link =
                route_link(pixels, phase, row, col, i32::from(to_row), col + 1).map(|v| v == 1);
            evidence.graph.set_link(origin, to, link);
            if link == Some(true) {
                let kind = route_node(
                    pixels,
                    routes,
                    config.season,
                    phase,
                    i32::from(to_row),
                    col + 1,
                )
                .and_then(RouteNode::from_value);
                let mut badges = RouteReward::default();
                for badge in route_reward(
                    pixels,
                    routes,
                    config.season,
                    phase,
                    i32::from(to_row),
                    col + 1,
                )
                .into_iter()
                .flatten()
                {
                    match badge.as_str() {
                        "maskBody" => badges.mask_body = true,
                        "maskEngraving" => badges.mask_engraving = true,
                        "equipment" => badges.equipment = true,
                        "engraving" => badges.engraving = true,
                        "lightEngraving" => badges.light_engraving = true,
                        "darkEngraving" => badges.dark_engraving = true,
                        "maskOnly" => badges.mask_only = true,
                        "memory" => badges.memory = true,
                        "desire" => badges.desire = true,
                        _ => {}
                    }
                }
                evidence.graph.set_tile(
                    to,
                    kind.map(|kind| MapTile {
                        kind,
                        reward: badges,
                    }),
                );
            }
        }
        Some(evidence)
    }

    pub fn auxiliary(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
    ) -> Map<String, Value> {
        let pixels = image.view(result.sampled_rotation, self.exclusion);
        let mut auxiliary = Map::new();
        match result.frame.page_id {
            68 | 69 => {
                let entry = self.assets.entry();
                auxiliary.insert(
                    "storage".into(),
                    json!(
                        (0..3)
                            .map(|i| codex_storage(pixels, entry, i))
                            .collect::<Vec<_>>()
                    ),
                );
                auxiliary.insert(
                    "affixes".into(),
                    json!(
                        (0..3)
                            .map(|i| codex_affixes(pixels, entry, i))
                            .collect::<Vec<_>>()
                    ),
                );
            }
            31 => {
                auxiliary.insert(
                    "flashOuterBorder".into(),
                    crate::flash::ordinary_evidence(pixels, self.assets.private()),
                );
            }
            17 => {
                let routes = self.assets.routes();
                auxiliary.insert("upperRouteExists".into(), json!(route_upper(pixels)));
                auxiliary.insert(
                    "routeNodes".into(),
                    json!([1, 2, 3].map(|c| {
                        (1..=5)
                            .map(|r| route_node(pixels, routes, config.season, 0, r, c))
                            .collect::<Vec<_>>()
                    })),
                );
                auxiliary.insert(
                    "routeLinks".into(),
                    json!([1, 2, 3, 4, 5].map(|r| {
                        (1..=5)
                            .map(|end| route_link(pixels, 0, r, 1, end, 2))
                            .collect::<Vec<_>>()
                    })),
                );
                auxiliary.insert(
                    "routeRewards".into(),
                    json!([1, 2, 3].map(|c| {
                        (1..=5)
                            .map(|r| route_reward(pixels, routes, config.season, 0, r, c))
                            .collect::<Vec<_>>()
                    })),
                );
            }
            _ => (),
        }
        auxiliary
    }

    fn bottom_confirm(&self, pixels: Pixels<'_>) -> bool {
        self.mask(pixels, "bottomConfirmLive", 190, false)
            && [(490, 655), (790, 655), (490, 680), (790, 680)]
                .into_iter()
                .all(|(x, y)| rgb_is(pixels, x, y, rgb_orange))
    }

    fn start(&self, pixels: Pixels<'_>) -> Option<u16> {
        let exit = mask_array([
            [1215, 635, 1],
            [1208, 642, 1],
            [1208, 654, 1],
            [1217, 660, 1],
            [1225, 637, 1],
            [1225, 658, 1],
            [1219, 647, 1],
            [1228, 647, 1],
            [1229, 648, 1],
            [1214, 641, 0],
            [1214, 655, 0],
            [1232, 649, 0],
        ]);
        let logo = mask_array([
            [498, 270, 1],
            [600, 275, 1],
            [600, 330, 1],
            [507, 388, 1],
            [602, 429, 1],
            [625, 449, 1],
            [486, 274, 0],
            [510, 250, 0],
        ]);
        let exit_visible = pixels.mask(&exit, 220, 0, 0, true);
        if !exit_visible && !pixels.mask(&logo, 220, 0, 0, true) {
            return None;
        }
        let limits = if exit_visible {
            [(518, 640), (640, 763)]
        } else {
            [(599, 640), (640, 681)]
        };
        for (left, right) in limits {
            let mut visible = 0;
            for y in (566..590).step_by(2) {
                for x in (left..right).step_by(3) {
                    visible += usize::from(rgb_is(pixels, x, y, |rgb| {
                        rgb.into_iter().min().unwrap() >= 220
                    }));
                }
            }
            if visible < 12 {
                return Some(1);
            }
        }
        Some(53)
    }

    fn extra_reward_disabled(pixels: Pixels<'_>) -> bool {
        let disabled = [(700, 490), (900, 490), (700, 532), (900, 532)];
        let cancel_cross = [(269, 503), (285, 503), (269, 519), (285, 519)];
        let emblem = mask_array([
            [640, 158, 1],
            [642, 164, 1],
            [660, 152, 1],
            [620, 162, 0],
            [640, 145, 0],
        ]);
        disabled.into_iter().all(|(x, y)| {
            rgb_is(pixels, x, y, |rgb| {
                let low = *rgb.iter().min().unwrap();
                let high = *rgb.iter().max().unwrap();
                low >= 145 && high <= 225 && high - low <= 15
            })
        }) && rgb_is(pixels, 328, 511, |rgb| rgb.into_iter().all(|v| v < 90))
            && cancel_cross
                .into_iter()
                .all(|(x, y)| rgb_is(pixels, x, y, |rgb| rgb.into_iter().all(|v| v >= 200)))
            && pixels.mask(&emblem, 180, 0, 0, true)
            && [(946, 508), (952, 503)]
                .into_iter()
                .all(|(x, y)| rgb_is(pixels, x, y, |[r, _, b]| b >= 180 && b - r >= 25))
            && (500..524)
                .step_by(2)
                .flat_map(|y| (999..1012).step_by(2).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    rgb_is(pixels, x, y, |[r, g, b]| {
                        r >= 170 && r - g >= 35 && r - b >= 15 && b >= g
                    })
                })
                .take(8)
                .count()
                == 8
    }

    fn entry_page(
        &self,
        pixels: Pixels<'_>,
        config: &Config,
        eval: &mut Eval<'_>,
    ) -> Option<Recognition> {
        let tw = config.locale.as_deref() == Some("zh-TW");
        let m = |name, cut| self.mask(pixels, name, cut, false);
        let strict = |name, cut| self.mask(pixels, name, cut, true);
        let page = |id, s, title| Recognition::page(id, s, pixels, title, "own-entry-foreground");
        if tw && strict("difficultyUnlockTW", 220) {
            return Some(page(8, None, "征服新难度提示"));
        }
        let task_header = mask_array([
            [550, 78, 1],
            [560, 80, 1],
            [550, 90, 1],
            [550, 100, 1],
            [556, 101, 0],
            [570, 84, 1],
            [554, 76, 0],
            [1119, 84, 1],
            [1227, 96, 1],
            [1245, 96, 1],
            [1203, 87, 0],
            [1255, 79, 0],
        ]);
        let task = pixels.mask(&task_header, 220, 0, 0, true)
            && [47, 352, 658, 963].iter().all(|&x| {
                rgb_is(pixels, x, 177, |[r, g, b]| {
                    r > 210 && g > 85 && g < 180 && b < 90
                })
            });
        if m("battleCardChoiceLive", 220) || m("battleHandChoiceLive", 220) || task {
            return Some(page(19, Some(1), "战斗自主选牌").mark("battleCardChoice", json!(true)));
        }
        if m("cardRemovalPreviewTitleLive", 190) && m("cardRemovalPreviewCancelLive", 190) {
            if m("cardRemovalPreviewRemoveLive", 190) {
                return Some(page(71, Some(1), "移除卡牌详情预览"));
            }
            if m("cardRemovalPreviewSelectLive", 190) {
                return Some(page(71, Some(3), "移除卡牌选择预览"));
            }
        }
        if strict("flashSelectionPreviewLive", 190)
            && rgb_is(pixels, 720, 651, |[r, g, b]| {
                r >= 215 && (95..=160).contains(&g) && b <= 80
            })
        {
            return Some(page(71, Some(2), "闪光卡牌详情预览"));
        }
        if !tw
            && [(665, 650), (965, 650), (665, 690), (965, 690)]
                .into_iter()
                .filter(|&(x, y)| rgb_is(pixels, x, y, rgb_orange))
                .count()
                >= 3
            && layout(
                pixels,
                self.points("COPY_PREVIEW_TITLE_CN"),
                &self.defined_colors("COPY_PREVIEW_BUTTONS"),
            )
        {
            return Some(page(34, Some(2), "复制卡牌确认预览"));
        }
        if m("cardDetailTitleLive", 190)
            && m("cardDetailCloseLive", 190)
            && [(490, 655), (790, 655), (490, 680), (790, 680)]
                .into_iter()
                .all(|(x, y)| rgb_is(pixels, x, y, rgb_orange))
        {
            return Some(page(71, None, "卡牌查看详情"));
        }
        if m("communicationRetryLive", 220) || m("communicationRetryLiveTW", 220) {
            return Some(page(3, Some(4), "通讯不稳定重试").mark("networkRetry", json!(true)));
        }
        let toolbar = mask_array([
            [91, 64, 1],
            [192, 76, 1],
            [321, 101, 1],
            [402, 80, 1],
            [587, 93, 1],
            [750, 65, 1],
            [1188, 65, 1],
            [1150, 79, 1],
            [1184, 86, 1],
            [117, 70, 0],
            [111, 76, 0],
            [105, 92, 0],
            [117, 98, 0],
            [351, 82, 0],
            [370, 79, 0],
            [1153, 73, 0],
            [1178, 73, 0],
            [1154, 97, 0],
            [1177, 96, 0],
        ]);
        if pixels.mask(&toolbar, 210, 0, 0, true) {
            return Some(page(52, Some(1), "国际服公告界面"));
        }
        if let Some(id) = self.start(pixels) {
            return Some(page(
                id,
                None,
                if id == 1 {
                    "游戏封面加载中"
                } else {
                    "进入游戏界面"
                },
            ));
        }
        if strict("extraRewardReceiptLive", 220) {
            return Some(page(9, None, "获得道具提示"));
        }
        let extra_button = [(700, 490), (900, 490), (700, 532), (900, 532)];
        if extra_button
            .into_iter()
            .all(|(x, y)| rgb_is(pixels, x, y, rgb_orange))
            && strict("extraRewardDialogLive", 220)
        {
            return Some(
                page(2, None, "战利品验证卡领取确认")
                    .mark("extraReward", json!(true))
                    .mark("extraRewardUnavailable", json!(false)),
            );
        }
        for (name, title) in [
            ("workshopSuccessLive", "精密加工成功"),
            ("memoryMaterializeLive", "记忆实体化"),
        ] {
            if m(name, 190) && self.bottom_confirm(pixels) {
                return Some(page(64, None, title));
            }
        }
        if m("workshopTitleLive", 190) && m("workshopLeaveLive", 190) {
            return Some(page(62, None, "加工记忆卡牌界面"));
        }
        if m("enemyInfoWeakspotLive", 145) {
            return Some(page(19, None, "战斗中怪物简介"));
        }
        if strict("cardRecipientFreeLive", 220) {
            return Some(page(30, Some(0), "佩戴卡牌界面"));
        }
        if tw {
            for (name, title) in [
                ("explorationUnlockTW", "探索记录解锁提示"),
                ("bestiaryUnlockTW", "图鉴解锁提示"),
                ("rewardResetTW", "法典坐标提示"),
                ("coordinateResetTW", "法典坐标提示"),
            ] {
                if strict(name, 220) {
                    let frame = page(8, None, title);
                    return Some(if name == "coordinateResetTW" {
                        frame.mark("coordinateReset", json!(true))
                    } else {
                        frame
                    });
                }
            }
        }
        let confirm = mask_array([[1123, 660, 1], [1123, 676, 1]]);
        if m("copyCardChoiceLive", 220)
            || m("copyCardChoiceTW", 220)
            || strict("UPDATED_COPY_CHOICE", 220)
            || strict("UPDATED_COPY_CHOICE_TW", 220)
            || pixels.mask(&confirm, 205, 0, 0, true)
                && [
                    "UPDATED_COPY_CHOICE",
                    "UPDATED_COPY_CHOICE_TW",
                    "copyCardChoiceLive",
                    "copyCardChoiceTW",
                ]
                .into_iter()
                .any(|name| layout(pixels, self.points(name), &[]))
        {
            return Some(page(34, Some(1), "复制卡牌界面"));
        }
        if m("memoryChoiceGoldLive", 220)
            && (0..3).all(|slot| {
                (-3..=3).any(|dy| {
                    (-3..=3).any(|dx| {
                        pixels.mask(
                            self.points("memoryCardReady"),
                            220,
                            210 + 322 * slot + dx,
                            163 + dy,
                            false,
                        )
                    })
                })
            })
        {
            return Some(page(60, None, "选赠记忆卡牌界面"));
        }
        for (name, id, title, outcome) in [
            ("resultFailure", 40, "探险结果界面", Some("failure")),
            ("resultNormal", 40, "探险结果界面", Some("normal")),
            ("resultNormalBestLive", 40, "探险结果界面", Some("normal")),
            ("maskCard", 57, "选赠面具卡牌界面", None),
        ] {
            if m(name, 220) {
                let frame = page(id, None, title);
                return Some(if let Some(outcome) = outcome {
                    frame.mark("resultOutcome", json!(outcome))
                } else {
                    frame
                });
            }
        }
        if tw && (strict("maskCardTW", 220) || strict("maskCardTWNoPT", 220)) {
            return Some(page(57, None, "选赠面具卡牌界面"));
        }
        if m("ownerFateNotice", 200) && (m("ownerFateClose", 190) || m("ownerFateClose", 120))
            || tw && m("ownerFateNoticeTW", 220)
        {
            return Some(page(8, None, "获得物主命运提示"));
        }
        let team = || page(15, None, "编队界面");
        if tw && strict("teamTW", 220) {
            return Some(self.team_markers(pixels, eval, team()));
        }
        for (name, id, title, cut) in [
            ("team", 15, "编队界面", 200),
            ("openingFate", 25, "选赠命运界面", 210),
            ("rewardChoice", 69, "通关奖励法典界面", 220),
            ("choice", 68, "获得法典界面", 220),
            ("synthesis", 67, "法典合成界面", 220),
            ("slot", 14, "零式图简介界面", 220),
            ("reset", 8, "法典坐标提示", 220),
            ("rewardReset", 8, "法典坐标提示", 220),
        ] {
            if m(name, cut)
                || (name == "slot" && m("slotTW", cut))
                || (name == "synthesis" && m("synthesisTW", cut))
            {
                let result = page(id, None, title);
                return Some(if id == 15 {
                    self.team_markers(pixels, eval, result)
                } else {
                    result
                });
            }
        }
        None
    }

    fn team_markers(
        &self,
        pixels: Pixels<'_>,
        eval: &mut Eval<'_>,
        result: Recognition,
    ) -> Recognition {
        if [1136, 956]
            .into_iter()
            .all(|y| eval.predicate("编队模式图标判据", 686, y, 1.0, 1.0, 1.0) == Some(false))
        {
            let enter = mask_array([
                [1084, 657, 1],
                [1096, 656, 1],
                [1111, 657, 1],
                [1098, 646, 0],
                [1109, 657, 0],
            ]);
            return result.mark("teamModeUnavailable", json!(true)).mark(
                "teamEntryReady",
                json!(pixels.mask(&enter, 220, 0, 0, true)),
            );
        }
        result
    }

    fn clinic(&self, pixels: Pixels<'_>) -> Option<bool> {
        let private = self.assets.private();
        let anchors = private
            .clinic_anchors
            .iter()
            .map(|v| std::array::from_fn(|i| array_num(v, i)))
            .collect::<Vec<[i32; 6]>>();
        match colors(pixels, anchors.iter().copied(), 0, 0) {
            None => {
                return if anchors
                    .iter()
                    .filter(|&&a| colors(pixels, [a], 0, 0) == Some(true))
                    .count()
                    == anchors.len() - 1
                {
                    None
                } else {
                    Some(false)
                };
            }
            Some(false) => return Some(false),
            Some(true) => {}
        }
        for (title, warning) in [
            (&private.clinic_title, &private.clinic_warning),
            (&private.clinic_title_t_w, &private.clinic_warning_t_w),
        ] {
            let check = |points: &[Value], color: fn([u8; 3]) -> bool| -> Option<bool> {
                let mut mismatch = 0;
                for point in points {
                    let [x, y, on] = std::array::from_fn(|i| array_num(point, i));
                    mismatch += usize::from(color(pixels.absolute(x, y)?) != (on != 0));
                }
                Some(mismatch <= 2)
            };
            if check(title, |rgb| rgb.into_iter().max().unwrap() < 145)?
                && check(warning, |[r, g, b]| r > 220 && g < 160 && b < 190)?
            {
                return Some(true);
            }
        }
        Some(false)
    }

    fn caption(&self, pixels: Pixels<'_>, name: &str) -> Option<bool> {
        let private = self.assets.private();
        let (points, y, anchors) = if name == "divine" {
            (&private.divine_caption_points, 95, 400..636)
        } else {
            (&private.conversion_caption_points, 694, 260..261)
        };
        let shade = Color::parse("FFFFFF-303030", ColorOrder::Bgr).expect("valid constant");
        for base in anchors {
            let mut matched = true;
            for point in points {
                let x = point["x"].as_i64()? as i32;
                let dy = point["y"].as_i64()? as i32;
                let expected = point["lit"].as_bool()?;
                let found = pixels.region(
                    y - dy,
                    base + x,
                    Search {
                        dx: 0.0,
                        dy: 0.0,
                        rate: 1.0,
                        precision: 1.0,
                    },
                    &shade,
                )?;
                if found != expected {
                    matched = false;
                    break;
                }
            }
            if matched {
                return Some(true);
            }
        }
        Some(false)
    }

    fn story(&self, pixels: Pixels<'_>, eval: &mut Eval<'_>) -> Option<String> {
        if colors(pixels, self.defined_colors("STORY_CONTINUE_FOOTER"), 0, 0) != Some(true)
            || eval.top_season_mark() != Some(1)
            || !layout(pixels, self.points("STORY_CONTINUE_ARROW"), &[])
        {
            return None;
        }
        let crop = pixels.crop(Rect {
            x: 235,
            y: 583,
            w: 778,
            h: 77,
        })?;
        let mut ink = Vec::with_capacity(778 * 77);
        for y in 0..77 {
            for x in 0..778 {
                ink.push(crop.rgb(x, y).into_iter().min().unwrap() >= 170);
            }
        }
        if ink.iter().filter(|v| **v).count() >= 40 {
            let bytes = ink.chunks(8).map(|row| {
                row.iter()
                    .enumerate()
                    .fold(0_u8, |acc, (bit, on)| acc | (u8::from(*on) << (7 - bit)))
            });
            return Some(format!("story-continue:{:08x}", crate::crc32(bytes)));
        }
        let mut columns = [0_u8; 778];
        let mut count = 0;
        for y in 0..77 {
            for x in 0..778 {
                let [r, g, b] = crop.rgb(x, y).map(i16::from);
                if r >= 145 && r >= g.max(b) + 45 {
                    columns[x as usize] += 1;
                    count += 1;
                }
            }
        }
        if count < 40 {
            return None;
        }
        let left = columns.iter().position(|v| *v >= 2)?;
        let right = columns.iter().rposition(|v| *v >= 2)?;
        Some(format!("story-continue:red:{}", (right - left + 1) / 12))
    }

    fn notice(&self, pixels: Pixels<'_>, result: &mut Recognition) {
        let title = &result.title;
        if title == "卡牌闪光结果"
            || title == "通知提示"
                && layout(pixels, self.points("CARD_FLASH_TITLE"), &[])
                && layout(pixels, self.points("CARD_FLASH_CLOSE"), &[])
        {
            result.frame.subtype = None;
            result.proof = Some("card-flash-result".into());
            return;
        }
        let semantic = match title.as_str() {
            "获得物主命运提示" => Some("owner-fate-notice"),
            "探索记录解锁提示" => Some("exploration-unlock-notice"),
            "图鉴解锁提示" => Some("bestiary-unlock-notice"),
            "征服新难度提示" => Some("difficulty-unlock-notice"),
            _ => None,
        };
        if semantic.is_none() && self.mask(pixels, "pureMemoryNoticeTW", 220, true) {
            return;
        }
        let region = if result.frame.page_id == 9 {
            (86, 406, 1194, 430)
        } else if semantic == Some("owner-fate-notice") {
            (540, 402, 746, 496)
        } else if semantic.is_some() || title == "法典坐标提示" {
            (345, 390, 935, 477)
        } else {
            (530, 65, 750, 101)
        };
        let key = format!("notice:{title}:{}", semantic.unwrap_or(""));
        result
            .frame
            .markers
            .insert("noticeType".into(), json!([json!(title), json!(semantic)]));
        result.frame.markers.insert("noticeKey".into(), json!(key));
        let (left, top, right, bottom) = region;
        let mut bits = Vec::new();
        for y in (top..bottom).step_by(3) {
            for x in (left..right).step_by(3) {
                let Some(rgb) = pixels.absolute(x, y) else {
                    return;
                };
                bits.push(if rgb.into_iter().min().unwrap() >= 190 {
                    b'1'
                } else {
                    b'0'
                });
            }
        }
        let mut digits = String::new();
        let pad = (4 - bits.len() % 4) % 4;
        let mut val = 0_u32;
        for (i, b) in bits.iter().enumerate() {
            val = (val << 1) | u32::from(*b == b'1');
            if (i + pad) % 4 == 3 {
                digits.push(char::from_digit(val, 16).unwrap());
                val = 0;
            }
        }
        let content = digits.trim_start_matches('0');
        result.frame.markers.insert(
            "noticeContent".into(),
            json!(if content.is_empty() { "0" } else { content }),
        );
        result.frame.markers.insert(
            "noticeKey".into(),
            json!(format!("{key}:{:08x}", crate::crc32(bits))),
        );
    }

    fn read_direction(
        &self,
        pixels: Pixels<'_>,
        config: &Config,
        ocr: &dyn OcrProvider,
    ) -> Recognition {
        let mut eval = Eval::new(pixels, &self.program, &self.models, &self.assets, config);
        if let Some(page) = self.entry_page(pixels, config, &mut eval) {
            return self.dice(pixels, page);
        }
        if colors(
            pixels,
            [
                [20, 561, 156, 154, 255, 18],
                [256, 534, 189, 255, 255, 18],
                [256, 545, 115, 243, 247, 18],
                [244, 570, 132, 255, 255, 18],
            ],
            0,
            0,
        ) == Some(true)
        {
            return Recognition::page(73, Some(3), pixels, "次元隧道地图", "tunnel-signal-panel");
        }
        match self.clinic(pixels) {
            Some(true) => return Recognition::page(65, None, pixels, "金币治疗费用窗口", ""),
            None => {
                return Recognition::unknown(pixels, true, "incomplete-clinic-window")
                    .mark("overlayIncomplete", json!(true));
            }
            _ => {}
        }
        if let Some(frame) = self.safety(pixels, config, &mut eval) {
            return frame;
        }
        if config.season == Some(5)
            && let Some(frame) = self.s5_boss(pixels, config, ocr)
        {
            return frame;
        }
        if config.locale.as_deref() != Some("zh-TW")
            && ocr.supports(crate::OcrSite::ItemTitle)
            && crate::reward_equipment_evidence::gear_engraving_page(
                pixels,
                &self.rule_assets().private().gear_engraving_flow,
            )
        {
            return Recognition::page(
                70,
                None,
                pixels,
                "装备刻印界面",
                "gear-engraving-foreground",
            );
        }
        let (mut incomplete, mut overlay_incomplete) = (false, false);
        for check in &self.program.checks {
            let Some(mut hit) = eval.check(check) else {
                continue;
            };
            let page = check.page_id;
            if hit == Some(true) {
                hit = match page {
                    26 | 27 => {
                        if page == 27
                            && !overlay_incomplete
                            && eval.matches_group("选赠禁忌卡牌界面颜色") == Some(true)
                        {
                            return Recognition::page(
                                56,
                                None,
                                pixels,
                                "选赠禁忌卡牌界面",
                                "taboo-offer-foreground",
                            );
                        }
                        let markers = mask_array([[850, 663, 1], [1005, 665, 1]]);
                        if page == 26
                            && pixels.mask(&markers, 205, 0, 0, true)
                            && layout(pixels, self.points("UPDATED_DIVINE_CARD_LIST"), &[])
                        {
                            Some(false)
                        } else {
                            eval.matches_group("移除卡牌界面颜色").map(|v| !v)
                        }
                    }
                    34 if check.subtype == Some(1) => {
                        Some(self.mask(pixels, "copyCardChoiceLive", 220, false))
                    }
                    25 | 29 => match eval.probe("判据_神光一闪透镜颜色", &[]) {
                        Some(1) => {
                            if self.caption(pixels, "divine") == Some(true) {
                                Some(false)
                            } else {
                                None
                            }
                        }
                        None => None,
                        _ => Some(true),
                    },
                    31 => self.caption(pixels, "conversion").map(|v| !v),
                    32 => self.caption(pixels, "conversion"),
                    _ => Some(true),
                };
            }
            if hit == Some(true) && !check.fallback {
                if overlay_incomplete {
                    incomplete = true;
                    break;
                }
                let mut frame = Recognition::page(
                    page,
                    check.subtype,
                    pixels,
                    &check.title,
                    &format!("rule-source:{}", check.source_line),
                );
                if page == 4
                    && check.subtype == Some(0)
                    && let Some(story) = self.story(pixels, &mut eval)
                {
                    frame.proof = Some("story-continue-arrow".into());
                    frame = frame.mark("storyContinue", json!(story));
                }
                if page == 40 && config.locale.as_deref() == Some("zh-TW") {
                    for (name, outcome) in [
                        ("resultNormalBestTW", "normal"),
                        ("resultFailureTW", "failure"),
                    ] {
                        if self.mask(pixels, name, 220, true) {
                            frame.proof = Some(name.into());
                            frame = frame.mark("resultOutcome", json!(outcome));
                            break;
                        }
                    }
                }
                frame.missing = eval.missing;
                return self.dice(pixels, frame);
            }
            if hit.is_none() {
                incomplete = true;
                overlay_incomplete |= matches!(page, 2 | 3 | 65 | 71);
            }
        }
        if !overlay_incomplete {
            if let Some(story) = self.story(pixels, &mut eval) {
                return Recognition::page(4, Some(0), pixels, "剧情全景", "story-continue-arrow")
                    .mark("storyContinue", json!(story));
            }
            if layout(pixels, self.points("CARD_FLASH_TITLE"), &[])
                && layout(pixels, self.points("CARD_FLASH_CLOSE"), &[])
            {
                return Recognition::page(8, None, pixels, "卡牌闪光结果", "card-flash-result");
            }
            if layout(pixels, self.points("TRAINING_REWARD_TITLE_CN"), &[])
                && layout(pixels, self.points("TRAINING_REWARD_SKIP"), &[])
            {
                return Recognition::page(
                    29,
                    None,
                    pixels,
                    "训练卡牌界面",
                    "training-card-reward-chrome",
                );
            }
            if self.mask(pixels, "battleDeckHudLive", 155, false)
                && eval.top_season_mark() == Some(1)
            {
                return Recognition::page(19, None, pixels, "战斗中界面", "battle-deck-hud");
            }
        }
        let mut frame = Recognition::unknown(
            pixels,
            incomplete,
            if incomplete {
                "incomplete-predicates"
            } else {
                "no-source-rule-matched"
            },
        );
        frame.missing = eval.missing;
        if overlay_incomplete {
            frame = frame.mark("overlayIncomplete", json!(true));
        }
        frame
    }

    fn s5_boss(
        &self,
        pixels: Pixels<'_>,
        config: &Config,
        provider: &dyn OcrProvider,
    ) -> Option<Recognition> {
        let points = [self.points("S5_BOSS_CHOICE"), self.points("S5_BOSS_CARDS")].concat();
        let known = layout(pixels, &points, &[]);
        let tw = config.locale.as_deref() == Some("zh-TW");
        if !(known || tw && self.mask(pixels, "S5_BOSS_CARDS", 205, true)) {
            return None;
        }
        let ids = ["nb_en_00734", "nb_en_00735"];
        let candidates = [460, 820].map(|center| {
            let matched = if tw {
                match (OcrProbe::S5BossTitle { center }).read(pixels, provider) {
                    Some(OcrResult::Text(lines)) => ["審判的使者", "瓦爾特勞特"].map(|title| {
                        lines.iter().any(|line| {
                            line.text
                                .chars()
                                .filter(|c| !c.is_whitespace())
                                .eq(title.chars())
                        })
                    }),
                    _ => [false, false],
                }
            } else {
                let title = mask_array([
                    [63, 502, 1],
                    [-34, 503, 1],
                    [36, 509, 1],
                    [-66, 511, 1],
                    [61, 516, 1],
                    [-5, 511, 0],
                ]);
                let inverse = title.map(|p| MaskPoint { on: !p.on, ..p });
                [title, inverse].map(|points| {
                    [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)]
                        .into_iter()
                        .any(|(dx, dy)| pixels.mask(&points, 205, center + dx, dy, true))
                })
            };
            match matched {
                [true, false] => Some(ids[0]),
                [false, true] => Some(ids[1]),
                _ => None,
            }
        });
        if !known && (candidates.contains(&None) || candidates[0] == candidates[1]) {
            return None;
        }
        let mut ready = colors(
            pixels,
            [[1067, 659, 246, 144, 48, 24], [1170, 685, 241, 129, 44, 24]],
            0,
            0,
        );
        if ready == Some(false)
            && colors(
                pixels,
                [
                    [1067, 659, 195, 195, 195, 18],
                    [1170, 685, 195, 195, 195, 18],
                ],
                0,
                0,
            ) != Some(true)
        {
            ready = None;
        }
        let selected = [323, 683]
            .into_iter()
            .enumerate()
            .filter_map(|(i, x)| {
                (colors(
                    pixels,
                    [220, 324, 530].map(|y| [x, y, 138, 51, 95, 28]),
                    0,
                    0,
                ) == Some(true))
                .then_some(i)
            })
            .collect::<Vec<_>>();
        Some(
            Recognition::page(72, None, pixels, "记忆之末首领选择", "s5-boss-choice")
                .mark("bossChoiceReady", json!(ready))
                .mark("bossCandidates", json!(candidates))
                .mark(
                    "bossSelected",
                    json!(if let [i] = selected.as_slice() {
                        Some(i)
                    } else {
                        None
                    }),
                ),
        )
    }

    fn dice(&self, pixels: Pixels<'_>, frame: Recognition) -> Recognition {
        if frame.frame.markers.contains_key("networkRetry")
            || !matches!(frame.frame.page_id, 2 | 3 | 39)
        {
            return frame;
        }
        let data = &self.assets.private().dice_flow;
        for stage in ["insufficient", "confirm", "reroll"] {
            let Some(groups) = data[stage].as_array() else {
                continue;
            };
            let matched = groups.iter().any(|points| {
                points.as_array().is_some_and(|points| {
                    points.iter().all(|p| {
                        p[2].as_str()
                            .and_then(|s| Color::parse(s, ColorOrder::Bgr).ok())
                            .is_some_and(|color| {
                                pixels
                                    .absolute(array_num(p, 0), array_num(p, 1))
                                    .is_some_and(|rgb| color.matches(rgb, 1.0))
                            })
                    })
                })
            });
            if matched {
                return Recognition::page(39, None, pixels, "掷骰界面", "dice-fixed-button-colors")
                    .mark("diceStage", json!(stage))
                    .mark("diceContinuePoint", data["points"]["continue"].clone())
                    .mark(
                        "diceCancelPoint",
                        data["points"][if stage == "insufficient" {
                            "insufficientCancel"
                        } else {
                            "cancel"
                        }]
                        .clone(),
                    );
            }
        }
        frame
    }

    fn safety(
        &self,
        pixels: Pixels<'_>,
        config: &Config,
        eval: &mut Eval<'_>,
    ) -> Option<Recognition> {
        if colors(pixels, [[1130, 671, 248, 144, 48, 32]], 0, 0) != Some(true)
            || eval.top_season_mark() != Some(1)
        {
            return None;
        }
        let guards = self.defined_colors("SAFETY_EXIT_COLORS");
        let exit = layout(pixels, self.points("SAFETY_EXIT_ICON"), &guards);
        let page = |proof, ready| {
            Recognition::page(21, None, pixels, "安全区界面", proof)
                .mark("safetyExitReady", json!(ready))
        };
        if exit {
            let private = self.assets.private();
            let spec = &private.safety_rest_unavailable;
            if let Some(crop) = pixels.crop(rect(&spec["rect"]))
                && let Some(edges) = spec["edges"].as_array()
            {
                let w = array_num(&spec["searchSize"], 0);
                let h = array_num(&spec["searchSize"], 1);
                let contrast = spec["minimumContrast"].as_i64()? as i16;
                let hit = spec["minimumHits"].as_u64()? as usize;
                let light = |x, y| crop.rgb(x, y).map(i16::from).into_iter().sum::<i16>();
                if (0..h).any(|dy| {
                    (0..w).any(|dx| {
                        edges
                            .iter()
                            .filter(|e| {
                                let x = array_num(e, 0) + dx;
                                let y = array_num(e, 1) + dy;
                                array_num(e, 2) as i16 * (light(x + 2, y) - light(x, y)) >= contrast
                            })
                            .count()
                            >= hit
                    })
                }) {
                    return Some(page("safety-exit-button", true));
                }
            }
            let shop = &private.safety_shop_title;
            let shape = Glyph::sample(pixels, rect(&shop["rect"]), |rgb| {
                let low = rgb.into_iter().min().unwrap();
                low >= 210 && rgb.into_iter().max().unwrap() - low < 35
            });
            if let Some(shape) = shape
                && shop["glyphs"]
                    .as_array()?
                    .iter()
                    .filter_map(Glyph::from_json)
                    .any(|model| similarity(&shape, &model, 0.80, 0.13) >= 0.80)
            {
                return Some(page("safety-shop-title", false));
            }
            if gold_flash(pixels, &json!(private.safety_gold_flash)).is_some() {
                return Some(page("safety-gold-card", false));
            }
        }
        if (exit || layout(pixels, self.points("SAFETY_EXIT_ICON_DIM"), &guards))
            && (!exit || config.season == Some(5))
            && meditation_disabled(pixels, config.locale.as_deref())
        {
            return Some(
                page("safety-meditation-disabled", false)
                    .mark("safetyMeditationDisabled", json!(true)),
            );
        }
        None
    }
}

fn meditation_disabled(pixels: Pixels<'_>, locale: Option<&str>) -> bool {
    let Some(crop) = pixels.crop(Rect {
        x: 984,
        y: 419,
        w: 136,
        h: 52,
    }) else {
        return false;
    };
    let points = if locale == Some("zh-CN") {
        [
            (1025, 452, -1),
            (1017, 439, -1),
            (1024, 438, -1),
            (1025, 443, -1),
            (1014, 441, 1),
            (1038, 438, 1),
            (1037, 447, 1),
            (1028, 443, 1),
            (1043, 450, -1),
            (1038, 443, 1),
            (1052, 443, -1),
            (1052, 453, -1),
            (1050, 450, 1),
            (1054, 448, 1),
            (1060, 451, -1),
            (1070, 450, 1),
            (1076, 454, 1),
            (1069, 454, 1),
            (1085, 452, -1),
            (1083, 445, 1),
        ]
    } else {
        [
            (1014, 438, -1),
            (1027, 441, -1),
            (1026, 449, -1),
            (1027, 436, -1),
            (1021, 439, -1),
            (1046, 449, -1),
            (1030, 440, 1),
            (1039, 445, 1),
            (1034, 435, -1),
            (1031, 449, 1),
            (1054, 440, -1),
            (1062, 449, -1),
            (1052, 445, 1),
            (1054, 450, -1),
            (1058, 450, 1),
            (1072, 448, 1),
            (1072, 443, 1),
            (1073, 452, -1),
            (1072, 439, 1),
            (1068, 445, -1),
        ]
    };
    let light = |x, y| crop.rgb(x, y).map(i16::from).into_iter().sum::<i16>();
    (0..33).any(|dy| {
        (0..61).any(|dx| {
            points
                .iter()
                .filter(|&&(x, y, sign)| {
                    let x = x - 1014 + dx;
                    let y = y - 435 + dy;
                    sign * (light(x + 2, y) - light(x, y)) >= 120
                })
                .count()
                >= 16
        })
    })
}
