use crate::{
    Color, ColorOrder, ColorPoint, GridModels, MaskPoint, Pixels, Rect, RgbaFrame, Rotation, Search,
};
use crate::{
    Config,
    auxiliary::{route_link, route_node, route_upper},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use sugar_assets::{Assets, ColorGroup, Scenes};

#[derive(Clone, Debug, PartialEq)]
enum Datum {
    Unknown,
    Bool(bool),
    Number(f64),
    Text(String),
    Map,
    Group(String),
    Predicate(String),
    List(Vec<Datum>),
}

impl Datum {
    fn literal(value: &Value) -> Result<Self> {
        Ok(match value {
            Value::Null => Self::Unknown,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => Self::Number(n.as_f64().context("invalid number")?),
            Value::String(s) => Self::Text(s.clone()),
            Value::Array(a) => Self::List(a.iter().map(Self::literal).collect::<Result<_>>()?),
            Value::Object(_) => bail!("unsupported literal object"),
        })
    }

    fn truth(&self) -> bool {
        match self {
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0,
            Self::Text(s) => !s.is_empty(),
            Self::List(a) => !a.is_empty(),
            Self::Unknown => false,
            _ => true,
        }
    }

    fn number(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Bool(b) => Some(f64::from(u8::from(*b))),
            _ => None,
        }
    }

    fn integer(&self) -> Option<i32> {
        let n = self.number()?;
        (n.fract() == 0.0 && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX))
            .then_some(n as i32)
    }

    fn from_match(value: Option<bool>) -> Self {
        value.map_or(Self::Unknown, |v| Self::Number(f64::from(u8::from(v))))
    }
}

#[derive(Clone, Copy)]
enum Unary {
    Not,
    Neg,
    Number,
}

#[derive(Clone, Copy)]
enum Binary {
    Eq,
    Ne,
    Ge,
    Le,
    Add,
    Sub,
    Mul,
    Div,
    And,
    Or,
    Index,
}

enum Expr {
    Literal(Datum),
    Var(String),
    List(Vec<Expr>),
    Call(String, Vec<Expr>),
    Unary(Unary, Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>),
    Cases(Vec<(Expr, Expr)>, Box<Expr>),
}

fn string(value: &Value) -> Result<&str> {
    value.as_str().context("expected string")
}

impl Expr {
    fn parse(value: &Value) -> Result<Self> {
        let row = value.as_array().context("expression is not an array")?;
        let op = string(row.first().context("missing expression operator")?)?;
        let at = |i| row.get(i).context("missing expression operand");
        let list = |value: &Value| -> Result<Vec<Self>> {
            if value.as_object().is_some_and(|map| map.is_empty()) {
                return Ok(Vec::new());
            }
            value
                .as_array()
                .context("expected operands")?
                .iter()
                .map(Self::parse)
                .collect()
        };
        let expr = |i| -> Result<Box<Self>> { Ok(Box::new(Self::parse(at(i)?)?)) };
        Ok(match op {
            "literal" => Self::Literal(Datum::literal(row.get(1).unwrap_or(&Value::Null))?),
            "var" => Self::Var(string(at(1)?)?.to_owned()),
            "list" => Self::List(list(at(1)?)?),
            "call" => Self::Call(string(at(1)?)?.to_owned(), list(at(2)?)?),
            "cases" => {
                let cases = at(1)?
                    .as_array()
                    .context("invalid cases")?
                    .iter()
                    .map(|row| Ok((Self::parse(&row["when"])?, Self::parse(&row["value"])?)))
                    .collect::<Result<_>>()?;
                Self::Cases(cases, expr(2)?)
            }
            "not" => Self::Unary(Unary::Not, expr(1)?),
            "neg" => Self::Unary(Unary::Neg, expr(1)?),
            "number" => Self::Unary(Unary::Number, expr(1)?),
            _ => Self::Binary(
                match op {
                    "==" => Binary::Eq,
                    "~=" => Binary::Ne,
                    ">=" => Binary::Ge,
                    "<=" => Binary::Le,
                    "+" => Binary::Add,
                    "-" => Binary::Sub,
                    "*" => Binary::Mul,
                    "/" => Binary::Div,
                    "and" => Binary::And,
                    "or" => Binary::Or,
                    "index" => Binary::Index,
                    _ => bail!("unsupported expression node {op}"),
                },
                expr(1)?,
                expr(2)?,
            ),
        })
    }

    fn references_any(&self, names: &BTreeSet<&str>) -> bool {
        match self {
            Self::Var(name) => names.contains(name.as_str()),
            Self::List(list) | Self::Call(_, list) => {
                list.iter().any(|expr| expr.references_any(names))
            }
            Self::Unary(_, value) => value.references_any(names),
            Self::Binary(_, a, b) => a.references_any(names) || b.references_any(names),
            Self::Cases(branches, default) => {
                default.references_any(names)
                    || branches
                        .iter()
                        .any(|(a, b)| a.references_any(names) || b.references_any(names))
            }
            Self::Literal(_) => false,
        }
    }
}

type Group = (Vec<ColorPoint>, Option<String>);

pub struct Check {
    pub page_id: u16,
    pub title: String,
    pub source_line: u32,
    pub subtype: Option<u16>,
    pub fallback: bool,
    available: [bool; 2],
    condition: Expr,
}

pub struct Program {
    groups: BTreeMap<String, Group>,
    predicates: BTreeMap<String, Group>,
    pub checks: Vec<Check>,
    helpers: BTreeMap<String, (Vec<String>, Expr)>,
    manual: BTreeSet<String>,
    model: BTreeSet<String>,
    pub high: f64,
    pub full: f64,
    safety_skip: [Vec<MaskPoint>; 2],
}

fn group(value: &ColorGroup) -> Result<Group> {
    let points = value
        .points
        .iter()
        .map(|point| {
            let [x, y] = point
                .raw_xy
                .or(point.raw_offset)
                .context("color point without coordinates")?;
            Ok(ColorPoint {
                x,
                y,
                color: Color::parse(&point.raw_color, ColorOrder::Bgr)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(value.count == points.len(), "color group count mismatch");
    Ok((points, value.family.clone()))
}

impl Program {
    pub fn compile(
        source: &Scenes,
        precision: f64,
        exclusion: Option<Rect>,
        safety_skip: [Vec<MaskPoint>; 2],
    ) -> Result<Self> {
        ensure!((0.95..=1.05).contains(&precision), "unsupported precision");
        let read_groups =
            |values: &BTreeMap<String, ColorGroup>| -> Result<BTreeMap<String, Group>> {
                values
                    .iter()
                    .map(|(name, value)| {
                        Ok((name.clone(), group(value).with_context(|| name.clone())?))
                    })
                    .collect()
            };
        let mut groups = read_groups(&source.color_groups)?;
        let predicates = read_groups(&source.predicate_groups)?;
        let empty = RgbaFrame::new(vec![0; crate::FRAME_BYTES])?;
        let hidden = [Rotation::Normal, Rotation::Reversed].map(|r| {
            let pixels = empty.view(r, exclusion);
            groups
                .iter()
                .filter_map(|(name, (points, _))| {
                    let visible = points
                        .iter()
                        .filter(|p| pixels.visible(p, 0, 0, 0.0, 0.0))
                        .count();
                    (visible == 0 || visible < points.len().min(4).max(points.len().div_ceil(2)))
                        .then_some(name.as_str())
                })
                .collect::<BTreeSet<_>>()
        });
        let checks = source
            .scene_checks
            .iter()
            .map(|row| {
                let condition = Expr::parse(&row.condition)
                    .with_context(|| format!("scene line {}", row.source_line))?;
                let available = [
                    !condition.references_any(&hidden[0]),
                    !condition.references_any(&hidden[1]),
                ];
                Ok(Check {
                    page_id: row.page_id,
                    title: row.page.clone(),
                    source_line: row.source_line,
                    subtype: row.subtype,
                    fallback: row.fallback.unwrap_or(false),
                    available,
                    condition,
                })
            })
            .collect::<Result<_>>()?;
        if let Some(shop) = source.color_groups.get("德朗商店界面颜色") {
            let (mut points, family) = group(shop)?;
            points.retain(|p| (p.x, p.y) != (25, 1256));
            groups.insert("shop-uncovered".into(), (points, family));
        }
        let helpers = source
            .helper_conditions
            .iter()
            .map(|(name, h)| {
                let params = match &h.params {
                    Value::Array(a) => a
                        .iter()
                        .map(|s| Ok(string(s)?.to_owned()))
                        .collect::<Result<_>>()?,
                    Value::Object(map) if map.is_empty() => Vec::new(),
                    _ => bail!("unsupported helper parameters for {name}"),
                };
                Ok((
                    name.clone(),
                    (
                        params,
                        Expr::parse(&h.condition).with_context(|| name.clone())?,
                    ),
                ))
            })
            .collect::<Result<_>>()?;
        let f = &source.source_precision;
        let up = ((precision - f.base) / f.up).max(0.0);
        let down = ((precision - f.base) / f.down).min(0.0);
        Ok(Self {
            groups,
            predicates,
            checks,
            helpers,
            manual: source.manual_probes.iter().cloned().collect(),
            model: source.model_probes.keys().cloned().collect(),
            safety_skip,
            full: f.full_base + f.full_up * up + f.full_down * down,
            high: f.high_base + f.high_up * up + f.high_down * down,
        })
    }
}

pub struct Eval<'a> {
    pub pixels: Pixels<'a>,
    program: &'a Program,
    models: &'a GridModels,
    config: &'a Config,
    assets: &'a Assets,
    model_calls: u8,
    pub missing: BTreeSet<String>,
}

impl<'a> Eval<'a> {
    pub fn new(
        pixels: Pixels<'a>,
        program: &'a Program,
        models: &'a GridModels,
        assets: &'a Assets,
        config: &'a Config,
    ) -> Self {
        Self {
            pixels,
            program,
            models,
            assets,
            config,
            model_calls: 0,
            missing: BTreeSet::new(),
        }
    }

    pub fn check(&mut self, check: &Check) -> Option<Option<bool>> {
        check.available[usize::from(self.pixels.rotation.id())].then(|| {
            match self.evaluate(&check.condition, &[]) {
                Datum::Bool(value) => Some(value),
                Datum::Unknown => None,
                _ => Some(false),
            }
        })
    }

    pub fn text_probe(&mut self, name: &str) -> Option<String> {
        self.text_probe_args(name, &[])
    }

    pub(crate) fn text_probe_args(&mut self, name: &str, args: &[i32]) -> Option<String> {
        let args = args
            .iter()
            .map(|v| Datum::Number(f64::from(*v)))
            .collect::<Vec<_>>();
        match self.call(name, &args) {
            Datum::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn numeric_probe(&mut self, name: &str, args: &[i32]) -> Option<f64> {
        let values: Vec<_> = args.iter().map(|v| Datum::Number(f64::from(*v))).collect();
        self.call(name, &values).number()
    }

    pub fn unhidden_checkpoint(&mut self) -> Option<i32> {
        let (_, Expr::Cases(branches, _)) = self.program.helpers.get("判据_检查点进度")?
        else {
            return None;
        };
        let mut stages = BTreeSet::new();
        for (when, value) in branches {
            let Expr::Literal(value) = value else {
                return None;
            };
            let stage = value.integer()?;
            if stage == 1 {
                continue;
            }
            match self.evaluate(when, &[]) {
                Datum::Bool(true) => {
                    stages.insert(stage);
                }
                Datum::Bool(false) => {}
                _ => return None,
            }
        }
        match stages.len() {
            0 => Some(0),
            1 => stages.first().copied(),
            _ => Some(-1),
        }
    }

    pub fn probe(&mut self, name: &str, args: &[i32]) -> Option<i32> {
        let values: Vec<_> = args.iter().map(|v| Datum::Number(f64::from(*v))).collect();
        self.call(name, &values).integer()
    }

    pub fn predicate(
        &mut self,
        name: &str,
        bx: i32,
        by: i32,
        dx: f64,
        dy: f64,
        rate: f64,
    ) -> Option<bool> {
        let (points, _) = self.program.predicates.get(name)?;
        self.pixels.group(
            points,
            bx,
            by,
            Search {
                dx,
                dy,
                rate,
                precision: self.program.high,
            },
        )
    }

    pub fn top_season_mark(&mut self) -> Option<i32> {
        self.call(
            "触发判据_右上沉三标颜色",
            &[Datum::List(Vec::new()), Datum::Number(3.0)],
        )
        .integer()
    }

    pub fn matches_group(&mut self, name: &str) -> Option<bool> {
        self.group(name, self.program.high)
    }

    fn group(&mut self, name: &str, precision: f64) -> Option<bool> {
        let name = if name == "选赠面具卡牌界面颜色" {
            if self.config.region == 1 {
                "_TW"
            } else {
                "_CN"
            }
        } else {
            name
        };
        let key = if name == "德朗商店界面颜色" && self.pixels.rotation == Rotation::Normal
        {
            "shop-uncovered"
        } else {
            name
        };
        let Some((points, _)) = self.program.groups.get(key) else {
            self.missing.insert(format!("color-group:{name}"));
            return None;
        };
        let found = self.pixels.group(
            points,
            0,
            0,
            Search {
                dx: 0.0,
                dy: 0.0,
                rate: 1.0,
                precision,
            },
        );
        if name == "安全区界面颜色" && found == Some(false) {
            let anchor = [
                MaskPoint {
                    x: 1123,
                    y: 660,
                    on: true,
                    cut: None,
                },
                MaskPoint {
                    x: 1123,
                    y: 676,
                    on: true,
                    cut: None,
                },
            ];
            if self.pixels.mask(&anchor, 205, 0, 0, true) {
                return Some(
                    self.program
                        .safety_skip
                        .iter()
                        .any(|points| crate::recognizer::layout(self.pixels, points, &[])),
                );
            }
        }
        found
    }

    fn unavailable(&mut self, name: String) -> Datum {
        self.missing.insert(name);
        Datum::Unknown
    }

    fn var(&mut self, name: &str, vars: &[(&str, &Datum)]) -> Datum {
        if let Some((_, value)) = vars.iter().find(|(key, _)| *key == name) {
            return (*value).clone();
        }
        match name {
            "高精度" => Datum::Number(self.program.high),
            "全精度" => Datum::Number(self.program.full),
            "IS_R" => Datum::Number(f64::from(self.pixels.rotation.id())),
            "IS_界面选择:CG" => Datum::List(Vec::new()),
            "判据P" | "判据C" | "事件P" | "事件C" | "命运P" | "命运C" => {
                Datum::Text(name.into())
            }
            "映射X" | "映射Y" | "映射D" => Datum::Map,
            name if self.program.groups.contains_key(name) || name == "选赠面具卡牌界面颜色" => {
                Datum::Group(name.into())
            }
            name if self.program.predicates.contains_key(name) => Datum::Predicate(name.into()),
            _ => self.unavailable(format!("variable:{name}")),
        }
    }

    fn evaluate(&mut self, expr: &Expr, vars: &[(&str, &Datum)]) -> Datum {
        match expr {
            Expr::Literal(value) => value.clone(),
            Expr::Var(name) => self.var(name, vars),
            Expr::List(values) | Expr::Call(_, values) => {
                let values: Vec<_> = values
                    .iter()
                    .map(|expr| self.evaluate(expr, vars))
                    .collect();
                if values.contains(&Datum::Unknown) {
                    return Datum::Unknown;
                }
                match expr {
                    Expr::Call(name, _) => self.call(name, &values),
                    _ => Datum::List(values),
                }
            }
            Expr::Cases(branches, default) => {
                for (when, value) in branches {
                    match self.evaluate(when, vars) {
                        Datum::Unknown => return Datum::Unknown,
                        Datum::Bool(true) => return self.evaluate(value, vars),
                        _ => {}
                    }
                }
                self.evaluate(default, vars)
            }
            Expr::Unary(op, value) => {
                let value = self.evaluate(value, vars);
                if value == Datum::Unknown {
                    return value;
                }
                match op {
                    Unary::Not => Datum::Bool(!value.truth()),
                    Unary::Neg => value.number().map_or(Datum::Unknown, |n| Datum::Number(-n)),
                    Unary::Number => value
                        .number()
                        .map_or(Datum::Unknown, |n| Datum::Number(n.trunc())),
                }
            }
            Expr::Binary(op, a, b) => {
                let a = self.evaluate(a, vars);
                if matches!(op, Binary::And | Binary::Or) {
                    let early = matches!(op, Binary::Or);
                    if a == Datum::Bool(early) {
                        return a;
                    }
                    let b = self.evaluate(b, vars);
                    return if b == Datum::Bool(early) {
                        b
                    } else if a == Datum::Unknown || b == Datum::Unknown {
                        Datum::Unknown
                    } else {
                        Datum::Bool(!early)
                    };
                }
                let b = self.evaluate(b, vars);
                self.binary(*op, a, b)
            }
        }
    }

    fn binary(&mut self, op: Binary, a: Datum, b: Datum) -> Datum {
        if a == Datum::Unknown || b == Datum::Unknown {
            return Datum::Unknown;
        }
        match op {
            Binary::Eq => return Datum::Bool(a == b),
            Binary::Ne => return Datum::Bool(a != b),
            Binary::Index => {
                return match (a, b.integer()) {
                    (Datum::Map, Some(i)) => Datum::Number(f64::from(i) - 1.0),
                    (Datum::Group(name), Some(1 | 2)) => Datum::Group(name),
                    (Datum::List(values), Some(i)) if i > 0 && (i as usize) <= values.len() => {
                        values[i as usize - 1].clone()
                    }
                    _ => self.unavailable("index-type".into()),
                };
            }
            _ => {}
        }
        let (Some(a), Some(b)) = (a.number(), b.number()) else {
            return Datum::Unknown;
        };
        match op {
            Binary::Ge => Datum::Bool(a >= b),
            Binary::Le => Datum::Bool(a <= b),
            Binary::Add => Datum::Number(a + b),
            Binary::Sub => Datum::Number(a - b),
            Binary::Mul => Datum::Number(a * b),
            Binary::Div if b != 0.0 => Datum::Number(a / b),
            Binary::Div => self.unavailable("division-zero".into()),
            _ => unreachable!(),
        }
    }

    fn call(&mut self, name: &str, args: &[Datum]) -> Datum {
        let number = |i: usize| args.get(i).and_then(Datum::number);
        match (name, args) {
            ("对比颜色", [p, Datum::Group(group), ..]) => {
                return Datum::from_match(p.number().and_then(|n| self.group(group, n)));
            }
            (
                "采样域包含颜色组",
                [
                    _,
                    Datum::List(origin),
                    Datum::Text(family_p),
                    Datum::Predicate(name),
                    Datum::Text(family_c),
                    ..,
                ],
            ) => {
                let (points, family) = &self.program.predicates[name];
                let family = family.as_deref().unwrap_or("判据");
                if family_p != &format!("{family}P") || family_c != &format!("{family}C") {
                    return self.unavailable("predicate-arguments".into());
                }
                if let ([x, y, ..], Some(dx), Some(dy), Some(rate), Some(precision)) = (
                    origin.as_slice(),
                    number(5),
                    number(6),
                    number(7),
                    number(0),
                ) && let (Some(x), Some(y)) = (x.integer(), y.integer())
                {
                    return Datum::from_match(self.pixels.group(
                        points,
                        x,
                        y,
                        Search {
                            dx,
                            dy,
                            rate,
                            precision,
                        },
                    ));
                }
                return self.unavailable("predicate-arguments".into());
            }
            ("论域包含颜色", [x, y, dx, dy, Datum::Text(color), p, ..]) => {
                if let (Some(x), Some(y), Some(dx), Some(dy), Some(precision), Ok(color)) = (
                    x.integer(),
                    y.integer(),
                    dx.number(),
                    dy.number(),
                    p.number(),
                    Color::parse(color, ColorOrder::Bgr),
                ) {
                    return Datum::from_match(self.pixels.region(
                        x,
                        y,
                        Search {
                            dx,
                            dy,
                            rate: 1.0,
                            precision,
                        },
                        &color,
                    ));
                }
                return self.unavailable("region-arguments".into());
            }
            _ => {}
        }
        if let Some((params, expr)) = self.program.helpers.get(name) {
            if args.len() < params.len() {
                return self.unavailable(format!("predicate-argument:{name}"));
            }
            let vars: Vec<_> = params.iter().map(String::as_str).zip(args).collect();
            return self.evaluate(expr, &vars);
        }
        if self.program.manual.contains(name) {
            return self.manual(name, args);
        }
        if self.program.model.contains(name) {
            if self.model_calls >= 12 {
                return Datum::Unknown;
            }
            let Some(Datum::List(rect)) = args.first() else {
                return self.unavailable(format!("model-rect:{name}"));
            };
            let mut coords = Vec::new();
            for part in rect {
                if let Datum::List(pair) = part {
                    coords.extend(pair.iter().filter_map(Datum::integer));
                } else if let Some(v) = part.integer() {
                    coords.push(v);
                }
            }
            let Ok(rect) = coords.try_into() else {
                return self.unavailable(format!("model-rect:{name}"));
            };
            self.model_calls += 1;
            return self
                .models
                .identify(name, self.pixels, rect, self.config.locale.as_deref())
                .map_or(Datum::Unknown, |(name, _)| Datum::Text(name.to_owned()));
        }
        self.unavailable(format!("predicate:{name}"))
    }
    fn manual(&mut self, name: &str, args: &[Datum]) -> Datum {
        let numeric = |v: Option<u8>| v.map_or(Datum::Unknown, |n| Datum::Number(f64::from(n)));
        let region = |x, y, dx, dy, raw| {
            self.pixels.region(
                x,
                y,
                Search {
                    dx,
                    dy,
                    rate: 1.0,
                    precision: 1.0,
                },
                &Color::parse(raw, ColorOrder::Bgr).expect("valid source color"),
            )
        };
        match (name, args) {
            ("判据_分路上路存在", _) => numeric(route_upper(self.pixels)),
            ("判据_HP", _) => {
                for i in (1..=10).rev() {
                    let y = 34
                        + ((471.0 * (f64::from(i) - 0.5)).round_ties_even() / 10.0).floor() as i32;
                    match region(692, y, 4.0, 23.0, "71CD4C-202030") {
                        Some(true) => return Datum::Number(1.0 - f64::from(10 - i) / 10.0),
                        None => return Datum::Unknown,
                        Some(false) => {}
                    }
                }
                Datum::Number(0.0)
            }
            ("判据_格子价值", [phase, row, col, Datum::List(values)]) => {
                if let (Some(phase), Some(row), Some(col)) =
                    (phase.integer(), row.integer(), col.integer())
                {
                    let node = route_node(
                        self.pixels,
                        self.assets.routes(),
                        self.config.season,
                        phase,
                        row,
                        col,
                    );
                    return match node {
                        Some(0) => Datum::Number(0.0),
                        Some(i) => values
                            .get(usize::from(i) - 1)
                            .cloned()
                            .unwrap_or(Datum::Unknown),
                        None => Datum::Unknown,
                    };
                }
                self.unavailable("route-arguments".into())
            }
            ("判据_分路连通", [phase, fr, fc, tr, tc]) => {
                if let (Some(phase), Some(fr), Some(fc), Some(tr), Some(tc)) = (
                    phase.integer(),
                    fr.integer(),
                    fc.integer(),
                    tr.integer(),
                    tc.integer(),
                ) {
                    return numeric(route_link(self.pixels, phase, fr, fc, tr, tc));
                }
                self.unavailable("route-arguments".into())
            }
            ("判据_未知区品质", [layout]) => {
                let names: &[&str] = match layout.integer() {
                    Some(1) => &["三选二"],
                    Some(2) => &["二选一", "二选二"],
                    Some(3) => &["三选一", "三选二", "三选三"],
                    _ => return self.unavailable("event-layout".into()),
                };
                let mut maximum = 0.0_f64;
                let mut unknown = false;
                for name in names {
                    if let Some(value) = self.call(&format!("判据_未知区{name}品质"), &[]).number()
                    {
                        maximum = maximum.max(value);
                    } else {
                        unknown = true;
                    }
                }
                if unknown && maximum < 2.0 {
                    Datum::Unknown
                } else {
                    Datum::Number(maximum)
                }
            }
            ("判据_未知区可选项", [layout, id]) => {
                let id = match id {
                    Datum::Text(name) => self
                        .assets
                        .scenes()
                        .point_ids
                        .get(name)
                        .and_then(|row| row["id"].as_i64())
                        .and_then(|v| i32::try_from(v).ok()),
                    _ => id.integer(),
                };
                let col = [
                    "未知区界面选左点位",
                    "未知区界面选中点位",
                    "未知区界面选右点位",
                ]
                .into_iter()
                .position(|name| {
                    self.assets.scenes().point_ids[name]["id"].as_i64() == id.map(i64::from)
                });
                let y = match (layout.integer(), col) {
                    (Some(1 | 3), Some(col)) => [305, 639, 973][col],
                    (Some(2), Some(0)) => 471,
                    (Some(2), Some(2)) => 807,
                    (Some(2), Some(1)) => return Datum::Number(0.0),
                    _ => return self.unavailable("event-layout".into()),
                };
                let shade = "FFFFFF-181818|C6FFFF-181818|FFFF73-181818|FFFFE7-181818";
                let values = [11, 55].map(|x| region(x, y, 1.0, 1.0, shade));
                Datum::from_match(if values.contains(&Some(true)) {
                    Some(true)
                } else if values.contains(&None) {
                    None
                } else {
                    Some(false)
                })
            }
            _ => self.unavailable(format!("manual-probe:{name}")),
        }
    }
}
