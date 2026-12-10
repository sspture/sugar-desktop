use crate::Pixels;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::collections::BTreeMap;
use sugar_assets::Models;

#[derive(Clone, Copy)]
enum Channel {
    W,
    R,
    G,
    B,
    Wh,
    Kh,
    Rh,
    Gh,
    Bh,
    Ch,
    Mh,
    Yh,
}

impl Channel {
    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "W" => Self::W,
            "R" => Self::R,
            "G" => Self::G,
            "B" => Self::B,
            "Wh" => Self::Wh,
            "Kh" => Self::Kh,
            "Rh" => Self::Rh,
            "Gh" => Self::Gh,
            "Bh" => Self::Bh,
            "Ch" => Self::Ch,
            "Mh" => Self::Mh,
            "Yh" => Self::Yh,
            _ => bail!("unknown DSC channel {s}"),
        })
    }
    fn extract(self, rgb: [u8; 3]) -> f64 {
        let [r, g, b] = rgb.map(f64::from);
        match self {
            Self::W => (r + g + b) / 3.0,
            Self::R => r,
            Self::G => g,
            Self::B => b,
            Self::Wh => r.max(g).max(b) + r.min(g).min(b) - 255.0,
            Self::Kh => 255.0 - r.max(g).max(b) - r.min(g).min(b),
            Self::Rh => r - (g + b) / 2.0,
            Self::Gh => g - (r + b) / 2.0,
            Self::Bh => b - (r + g) / 2.0,
            Self::Ch => (b + g) / 2.0 - r,
            Self::Mh => (r + b) / 2.0 - g,
            Self::Yh => (r + g) / 2.0 - b,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Average,
    Binary,
}

fn mode(s: &str) -> Result<Mode> {
    match s {
        "255AVR" => Ok(Mode::Average),
        "01MAXGEQ" => Ok(Mode::Binary),
        _ => bail!("unknown DSC mode {s}"),
    }
}

#[derive(Clone, Copy)]
struct Geometry {
    width: usize,
    height: usize,
}

struct Layer {
    channel: Channel,
    mode: Mode,
    geometry: Geometry,
    threshold: f64,
}

struct Grid {
    geometry: Geometry,
    cells: Vec<f64>,
}

struct Template {
    label: String,
    locales: Option<Vec<String>>,
    grids: Vec<Grid>,
}

struct Group {
    layers: Vec<Layer>,
    templates: Vec<Template>,
    search: [usize; 4],
    necessary: f64,
    sufficient: f64,
}

pub struct GridModels(BTreeMap<String, Group>);

fn rows(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split(',').map(str::trim).collect())
}

fn dimensions(width: &str, height: &str) -> Result<Geometry> {
    let geometry = Geometry {
        width: width.parse()?,
        height: height.parse()?,
    };
    ensure!(
        geometry.width > 0 && geometry.height > 0,
        "zero DSC grid dimensions"
    );
    Ok(geometry)
}

fn load_template(text: &str, layers: &[(String, Layer)]) -> Result<Vec<Grid>> {
    let mut rows = rows(text);
    let mut grids = BTreeMap::new();
    while let Some(row) = rows.next() {
        let [channel, kind, w, h, ..] = row.as_slice() else {
            bail!("invalid DSC grid header")
        };
        let key = format!("{channel}:{kind}");
        let mode = mode(kind)?;
        let geometry = dimensions(w, h)?;
        let mut cells = Vec::with_capacity(geometry.width * geometry.height);
        for _ in 0..geometry.height {
            let row = rows.next().context("truncated DSC values")?;
            ensure!(row.len() == geometry.width, "invalid DSC column count");
            for raw in row {
                let value = raw.parse::<i32>()?;
                ensure!(
                    mode != Mode::Binary || matches!(value, 0 | 1),
                    "non-binary DSC cell"
                );
                cells.push(f64::from(value));
            }
        }
        ensure!(
            grids.insert(key, Grid { geometry, cells }).is_none(),
            "duplicate DSC grid"
        );
    }
    let ordered = layers
        .iter()
        .map(|(key, _)| grids.remove(key).with_context(|| key.clone()))
        .collect::<Result<_>>()?;
    ensure!(grids.is_empty(), "unused DSC grid layers");
    Ok(ordered)
}

impl GridModels {
    pub fn compile(models: &Models) -> Result<Self> {
        let lookup = |descriptor: &Value, key: &str| -> Result<&str> {
            let name = descriptor[key]
                .as_str()
                .with_context(|| format!("missing {key}"))?;
            models
                .files
                .get(name)
                .and_then(Value::as_str)
                .with_context(|| name.to_owned())
        };
        let mut groups = BTreeMap::new();
        for item in &models.groups {
            let name = item["predicate"]
                .as_str()
                .context("missing DSC predicate")?;
            let mut info = rows(lookup(item, "info")?);
            ensure!(
                info.next()
                    .is_some_and(|row| row.starts_with(&["Lumi", "DSC"])),
                "invalid DSC header"
            );
            let layers = info
                .map(|row| {
                    let [channel, kind, w, h, threshold, ..] = row.as_slice() else {
                        bail!("invalid DSC layer")
                    };
                    Ok((
                        format!("{channel}:{kind}"),
                        Layer {
                            channel: Channel::parse(channel)?,
                            mode: mode(kind)?,
                            geometry: dimensions(w, h)?,
                            threshold: threshold.parse()?,
                        },
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            ensure!(!layers.is_empty(), "empty DSC layer list");
            let default = if matches!(
                name,
                "判据_卡牌" | "判据_装备" | "判据_部位" | "判据_装备刻符" | "判据_面具纹"
            ) {
                None
            } else {
                Some("zh-CN")
            };
            let mut templates = Vec::new();
            for entry in item["models"].as_array().context("missing templates")? {
                let locales = if let Some(list) =
                    entry["locales"].as_array().filter(|list| !list.is_empty())
                {
                    if list.iter().any(Value::is_null) {
                        None
                    } else {
                        Some(
                            list.iter()
                                .map(|v| {
                                    v.as_str()
                                        .context("invalid template locale")
                                        .map(str::to_owned)
                                })
                                .collect::<Result<_>>()?,
                        )
                    }
                } else if entry.get("locale") == Some(&Value::Null) {
                    None
                } else {
                    entry["locale"]
                        .as_str()
                        .or(default)
                        .map(|s| vec![s.to_owned()])
                };
                templates.push(Template {
                    label: entry["label"]
                        .as_str()
                        .context("missing DSC label")?
                        .to_owned(),
                    locales,
                    grids: load_template(lookup(entry, "file")?, &layers)?,
                });
            }
            let search = serde_json::from_value::<[usize; 4]>(item["range"].clone())?;
            let necessary = item["necessary"]
                .as_f64()
                .context("missing necessary threshold")?;
            let sufficient = item["sufficient"]
                .as_f64()
                .context("missing sufficient threshold")?;
            ensure!(
                (0.0..=1.0).contains(&necessary) && (0.0..=1.0).contains(&sufficient),
                "invalid DSC threshold"
            );
            let group = Group {
                layers: layers.into_iter().map(|(_, layer)| layer).collect(),
                templates,
                search,
                necessary,
                sufficient,
            };
            ensure!(
                groups.insert(name.to_owned(), group).is_none(),
                "duplicate DSC predicate"
            );
        }
        Ok(Self(groups))
    }

    pub fn identify(
        &self,
        name: &str,
        pixels: Pixels<'_>,
        [x1, x2, y1, y2]: [i32; 4],
        locale: Option<&str>,
    ) -> Option<(&str, f64)> {
        let group = self.0.get(name)?;
        if x1 < 0 || x2 < x1 || x2 >= 720 || y1 < 0 || y2 < y1 || y2 >= 1280 {
            return None;
        }
        let crop = pixels.crop(crate::Rect {
            x: y1,
            y: 719 - x2,
            w: y2 - y1 + 1,
            h: x2 - x1 + 1,
        });
        if crop.is_none() {
            return Some(("■", -1.0));
        }
        let sample = group
            .layers
            .iter()
            .map(|layer| render(layer, pixels, [x1, x2, y1, y2]))
            .collect::<Option<Vec<_>>>()?;
        let mut best = (-1.0, "■");
        let [left, right, top, bottom] = group.search;
        for template in &group.templates {
            if let (Some(locale), Some(locales)) = (locale, &template.locales)
                && !locales.iter().any(|l| l == locale || l == "common")
            {
                continue;
            }
            for dx in left..=right {
                for dy in top..=bottom {
                    let current = score(&group.layers, &sample, &template.grids, dx, dy)?;
                    if current > best.0 {
                        best = (current, template.label.as_str());
                        if current >= group.sufficient {
                            return Some((
                                if current >= group.necessary {
                                    best.1
                                } else {
                                    "■"
                                },
                                current,
                            ));
                        }
                    }
                }
            }
        }
        Some((
            if best.0 >= group.necessary {
                best.1
            } else {
                "■"
            },
            best.0,
        ))
    }
}

fn edge(start: i32, end: i32, at: usize, cells: usize) -> i32 {
    let step = f64::from(end - start + 1) / cells as f64;
    (f64::from(start) + at as f64 * step + 0.5).floor() as i32
}

fn render(layer: &Layer, pixels: Pixels<'_>, [x1, x2, y1, y2]: [i32; 4]) -> Option<Grid> {
    let geometry = layer.geometry;
    let mut cells = Vec::with_capacity(geometry.width * geometry.height);
    for gy in 0..geometry.height {
        let top = edge(y1, y2, gy, geometry.height);
        let bottom = top.max(edge(y1, y2, gy + 1, geometry.height) - 1);
        for gx in 0..geometry.width {
            let left = edge(x1, x2, gx, geometry.width);
            let right = left.max(edge(x1, x2, gx + 1, geometry.width) - 1);
            let mut acc: f64 = if layer.mode == Mode::Binary {
                -255.0
            } else {
                0.0
            };
            for x in left..=right {
                for y in top..=bottom {
                    let [px, py] = pixels.rotation.map_portrait(x, y);
                    let channel = layer.channel.extract(pixels.pixel(px, py)?);
                    acc = if layer.mode == Mode::Binary {
                        acc.max(channel)
                    } else {
                        acc + channel
                    };
                }
            }
            cells.push(if layer.mode == Mode::Binary {
                f64::from(u8::from(acc >= layer.threshold))
            } else {
                acc / f64::from((bottom - top + 1) * (right - left + 1))
            });
        }
    }
    Some(Grid { geometry, cells })
}

fn score(
    layers: &[Layer],
    sample: &[Grid],
    templates: &[Grid],
    dx: usize,
    dy: usize,
) -> Option<f64> {
    let mut counts = [0_usize; 4];
    let (mut average, mut analog, mut binary) = (0.0, 0, 0);
    for ((layer, source), model) in layers.iter().zip(sample).zip(templates) {
        let Geometry {
            width: w,
            height: h,
        } = model.geometry;
        if dx + w > source.geometry.width || dy + h > source.geometry.height {
            return None;
        }
        let mut good = 0;
        for y in 0..h {
            for x in 0..w {
                let a = source.cells[(y + dy) * source.geometry.width + x + dx];
                let b = model.cells[y * w + x];
                if layer.mode == Mode::Binary {
                    counts[2 * usize::from(a != 0.0) + usize::from(b != 0.0)] += 1;
                } else if b - layer.threshold <= a && a <= b + layer.threshold {
                    good += 1;
                }
            }
        }
        if layer.mode == Mode::Binary {
            binary += 1;
        } else {
            analog += 1;
            average += good as f64 / (w * h) as f64;
        }
    }
    let sum = counts[1] + counts[2] + 2 * counts[3];
    if sum != 0 {
        average += (2 * counts[3]) as f64 / sum as f64 * f64::from(binary);
    }
    Some(average / f64::from(analog + binary))
}

#[cfg(test)]
mod tests {
    #[test]
    fn dsc_grid_rounding() {
        assert_eq!(super::edge(0, 4, 1, 2), 3);
        assert_eq!(super::edge(1, 5, 1, 2), 4);
    }
}
