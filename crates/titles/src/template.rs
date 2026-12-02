//! The template of a title (ADR 0021 § 2): a versioned JSON object of fields, elements and
//! animations. Read with [`Template::parse`], which checks everything a template may get
//! wrong (format, version, limits, field names, placeholders, groups, clocks) and says what.
//! Values are text with fields between braces: `{Nom}` is a field of the title,
//! `{home.score}` a datum of the show (teams and match, Phase 8B).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// The `format` of a template file.
pub const TEMPLATE_FORMAT: &str = "vma-titre";
/// The newest `version` read.
pub const TEMPLATE_VERSION: u32 = 1;
/// The canvas when a template gives none.
pub const DEFAULT_CANVAS: [f32; 2] = [1920.0, 1080.0];

pub const MAX_ELEMENTS: usize = 256;
pub const MAX_FIELDS: usize = 64;
/// Longest text of a template value or field value, in bytes.
pub const MAX_VALUE_BYTES: usize = 4096;
/// Groups of a template (animation units), the unnamed one included.
pub const MAX_GROUPS: usize = 16;
/// Clocks a template may show.
pub const MAX_CLOCKS: u8 = 32;

/// The prefixes of the show's data a value may name: `{home.name}`, `{match.period}`…
pub const DATA_PREFIXES: [&str; 6] = ["home", "away", "match", "team", "player", "data"];

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TemplateError {
    #[error("not a title template: {0}")]
    NotJson(String),
    #[error("not a title template (format {0:?})")]
    Format(String),
    #[error("template of a newer VMA (version {0})")]
    Version(u32),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub format: String,
    pub version: u32,
    pub name: String,
    /// « general », « sport »…
    #[serde(default)]
    pub category: String,
    /// The size the boxes are given in; scaled to the master resolution.
    #[serde(default = "default_canvas")]
    pub canvas: [f32; 2],
    #[serde(default)]
    pub fields: Vec<FieldSpec>,
    pub elements: Vec<Element>,
    #[serde(default)]
    pub animations: Animations,
}

fn default_canvas() -> [f32; 2] {
    DEFAULT_CANVAS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Image,
    Colour,
    Number,
}

/// A field of a title: what the operator, the API and the data sources change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldSpec {
    /// Letters, digits and `_` (the compat API names it `Nom.Text`).
    pub name: String,
    pub kind: FieldKind,
    /// Its value until changed; may name the show's data (`{player.name}`).
    #[serde(default)]
    pub default: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Element {
    Rect(RectElement),
    Text(TextElement),
    Image(ImageElement),
    Clock(ClockElement),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gradient {
    Down,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RectElement {
    #[serde(rename = "box")]
    pub area: [f32; 4],
    #[serde(default)]
    pub radius: f32,
    /// A colour (`#RRGGBB`, `#RRGGBBAA`) or a value naming one.
    pub fill: String,
    /// The gradient's end colour.
    #[serde(default)]
    pub fill2: Option<String>,
    #[serde(default)]
    pub gradient: Option<Gradient>,
    #[serde(default)]
    pub outline: Option<String>,
    #[serde(default)]
    pub outline_width: f32,
    #[serde(default)]
    pub group: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VAlignSpec {
    Top,
    #[default]
    Middle,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitSpec {
    /// Smaller down to half, then cut with « … » (ADR 0021, question C).
    #[default]
    Shrink,
    Clip,
    Wrap,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextElement {
    #[serde(rename = "box")]
    pub area: [f32; 4],
    pub value: String,
    #[serde(default)]
    pub font: String,
    pub size: f32,
    #[serde(default = "white")]
    pub colour: String,
    #[serde(default)]
    pub align: HAlign,
    #[serde(default)]
    pub valign: VAlignSpec,
    #[serde(default)]
    pub fit: FitSpec,
    /// Lines of a wrapped text, at most.
    #[serde(default = "two")]
    pub max_lines: u8,
    #[serde(default)]
    pub uppercase: bool,
    #[serde(default)]
    pub group: String,
}

fn white() -> String {
    "#FFFFFF".to_owned()
}

fn two() -> u8 {
    2
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFit {
    /// Whole, inside the box.
    #[default]
    Contain,
    /// Filling the box, cut.
    Cover,
    Stretch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageElement {
    #[serde(rename = "box")]
    pub area: [f32; 4],
    /// A file (PNG, JPEG), or a value naming one; empty: nothing drawn.
    pub value: String,
    #[serde(default)]
    pub fit: ImageFit,
    #[serde(default)]
    pub group: String,
}

/// How a clock is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ClockFormat {
    #[default]
    #[serde(rename = "mm:ss")]
    MmSs,
    #[serde(rename = "m:ss")]
    MSs,
    #[serde(rename = "mm:ss.d")]
    MmSsD,
    #[serde(rename = "m:ss.d")]
    MSsD,
    #[serde(rename = "hh:mm:ss")]
    HhMmSs,
    #[serde(rename = "h:mm:ss")]
    HMmSs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockElement {
    #[serde(rename = "box")]
    pub area: [f32; 4],
    /// Which clock of the title (0 to 31).
    #[serde(default)]
    pub clock: u8,
    #[serde(default)]
    pub format: ClockFormat,
    #[serde(default)]
    pub font: String,
    pub size: f32,
    #[serde(default = "white")]
    pub colour: String,
    #[serde(default)]
    pub align: HAlign,
    #[serde(default)]
    pub group: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animations {
    #[serde(default, rename = "in")]
    pub entry: Vec<Animation>,
    #[serde(default, rename = "out")]
    pub exit: Vec<Animation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnimationKind {
    Fade,
    Slide,
    Wipe,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    /// A group's name, `*` for every group.
    pub group: String,
    pub kind: AnimationKind,
    #[serde(default)]
    pub from: Side,
    pub ms: u32,
    #[serde(default)]
    pub delay_ms: u32,
    /// How far a slide goes, in canvas pixels.
    #[serde(default = "hundred")]
    pub distance: f32,
}

fn hundred() -> f32 {
    100.0
}

impl Template {
    /// Reads and checks a template.
    pub fn parse(json: &str) -> Result<Self, TemplateError> {
        if json.len() > 1 << 20 {
            return Err(TemplateError::Invalid("template larger than 1 MiB".into()));
        }
        let template: Template =
            serde_json::from_str(json).map_err(|e| TemplateError::NotJson(e.to_string()))?;
        template.check()?;
        Ok(template)
    }

    fn check(&self) -> Result<(), TemplateError> {
        let invalid = |m: String| Err(TemplateError::Invalid(m));
        if self.format != TEMPLATE_FORMAT {
            return Err(TemplateError::Format(self.format.clone()));
        }
        if self.version > TEMPLATE_VERSION {
            return Err(TemplateError::Version(self.version));
        }
        if !(self.canvas[0] >= 16.0 && self.canvas[1] >= 16.0) {
            return invalid(format!("canvas {:?} too small", self.canvas));
        }
        if self.elements.len() > MAX_ELEMENTS {
            return invalid(format!("more than {MAX_ELEMENTS} elements"));
        }
        if self.fields.len() > MAX_FIELDS {
            return invalid(format!("more than {MAX_FIELDS} fields"));
        }
        let mut names = std::collections::HashSet::new();
        for f in &self.fields {
            let ok = !f.name.is_empty()
                && f.name.len() <= 64
                && f.name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !ok {
                return invalid(format!(
                    "field name {:?}: letters, digits and _ only",
                    f.name
                ));
            }
            if !names.insert(f.name.to_ascii_lowercase()) {
                return invalid(format!("field {:?} twice", f.name));
            }
            self.check_value(&f.default, &format!("field {}", f.name), false)?;
        }
        let mut groups = vec![String::new()];
        for (n, e) in self.elements.iter().enumerate() {
            let what = format!("element {}", n + 1);
            let (area, group) = match e {
                Element::Rect(r) => {
                    self.check_value(&r.fill, &what, true)?;
                    for c in r.fill2.iter().chain(r.outline.iter()) {
                        self.check_value(c, &what, true)?;
                    }
                    (r.area, &r.group)
                }
                Element::Text(t) => {
                    self.check_value(&t.value, &what, true)?;
                    self.check_value(&t.colour, &what, true)?;
                    if !(t.size > 0.0 && t.size <= 1000.0) {
                        return invalid(format!("{what}: size {}", t.size));
                    }
                    (t.area, &t.group)
                }
                Element::Image(i) => {
                    self.check_value(&i.value, &what, true)?;
                    (i.area, &i.group)
                }
                Element::Clock(c) => {
                    if c.clock >= MAX_CLOCKS {
                        return invalid(format!("{what}: clock {} (0 to 31)", c.clock));
                    }
                    if !(c.size > 0.0 && c.size <= 1000.0) {
                        return invalid(format!("{what}: size {}", c.size));
                    }
                    self.check_value(&c.colour, &what, true)?;
                    (c.area, &c.group)
                }
            };
            if area.iter().any(|v| !v.is_finite()) || area[2] < 0.0 || area[3] < 0.0 {
                return invalid(format!("{what}: box {area:?}"));
            }
            if !groups.contains(group) {
                groups.push(group.clone());
            }
        }
        if groups.len() > MAX_GROUPS {
            return invalid(format!("more than {MAX_GROUPS} groups"));
        }
        for a in self.animations.entry.iter().chain(&self.animations.exit) {
            if a.group != "*" && !groups.contains(&a.group) {
                return invalid(format!("animation of unknown group {:?}", a.group));
            }
            if a.ms > 10_000 || a.delay_ms > 10_000 {
                return invalid("animation longer than 10 s".into());
            }
        }
        Ok(())
    }

    /// A value may name the title's fields (`fields`) and the show's data.
    fn check_value(&self, value: &str, what: &str, fields: bool) -> Result<(), TemplateError> {
        if value.len() > MAX_VALUE_BYTES {
            return Err(TemplateError::Invalid(format!("{what}: value too long")));
        }
        for name in placeholders(value) {
            let data = name
                .split_once('.')
                .is_some_and(|(prefix, rest)| DATA_PREFIXES.contains(&prefix) && !rest.is_empty());
            let field = fields && self.field(name).is_some();
            if !data && !field {
                return Err(TemplateError::Invalid(format!(
                    "{what}: unknown {{{name}}}"
                )));
            }
        }
        Ok(())
    }

    /// The field named `name` (any case).
    pub fn field(&self, name: &str) -> Option<&FieldSpec> {
        self.fields
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
    }

    /// The groups' names, the unnamed group first: an element's group is its place here.
    pub fn groups(&self) -> Vec<&str> {
        let mut groups = vec![""];
        for e in &self.elements {
            let g = match e {
                Element::Rect(r) => &r.group,
                Element::Text(t) => &t.group,
                Element::Image(i) => &i.group,
                Element::Clock(c) => &c.group,
            };
            if !groups.contains(&g.as_str()) {
                groups.push(g);
            }
        }
        groups
    }
}

/// The names between braces in `value`, in order.
pub fn placeholders(value: &str) -> impl Iterator<Item = &str> {
    value
        .split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}').map(|(name, _)| name.trim()))
}

/// The show's data a value may name (`home.name` → « Besançon »), Phase 8B; none before.
pub trait Data {
    fn get(&self, name: &str) -> Option<String>;
}

/// No data.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoData;

impl Data for NoData {
    fn get(&self, _: &str) -> Option<String> {
        None
    }
}

/// The values of a title's fields: those set, else their defaults (which may name data).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Values(pub HashMap<String, String>);

impl Values {
    /// The value of field `name`: set, else its default with the data filled in.
    pub fn field(&self, template: &Template, name: &str, data: &dyn Data) -> Option<String> {
        let spec = template.field(name)?;
        let set = self
            .0
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&spec.name))
            .map(|(_, v)| v.clone());
        Some(set.unwrap_or_else(|| fill(&spec.default, &|n| data.get(n))))
    }

    /// `value` with its fields and data filled in (an unknown name: empty).
    pub fn fill(&self, template: &Template, value: &str, data: &dyn Data) -> String {
        fill(value, &|name| {
            self.field(template, name, data).or_else(|| data.get(name))
        })
    }
}

/// `value` with each `{name}` replaced by `lookup(name)` (empty when `None`).
pub fn fill(value: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(open) = rest.find('{') {
        let (head, tail) = rest.split_at(open);
        out.push_str(head);
        match tail.find('}') {
            Some(close) => {
                let name = tail.get(1..close).unwrap_or("").trim();
                out.push_str(&lookup(name).unwrap_or_default());
                rest = tail.get(close + 1..).unwrap_or("");
            }
            None => {
                out.push_str(tail);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// A colour of a template: `#RRGGBB` or `#RRGGBBAA` (R'G'B', straight alpha), 0–1.
pub fn parse_colour(text: &str) -> Option<[f32; 4]> {
    let hex = text.trim().strip_prefix('#')?;
    let byte = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
    let alpha = match hex.len() {
        6 => 255,
        8 => byte(6)?,
        _ => return None,
    };
    Some([byte(0)?, byte(2)?, byte(4)?, alpha].map(|v| f32::from(v) / 255.0))
}
