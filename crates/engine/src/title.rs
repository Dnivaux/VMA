//! Native titles in the show's state (Phase 8A, ADR 0021 § 1): which template a title input
//! shows, the values set on its fields, its clocks, the animation asked for. The template
//! itself is read by the titles' thread (`vma-titles`): the engine never reads a file.
//! Clocks and animations are dated on the stream clock by `vma-control` when their command
//! arrives (as replay marks): the journal replays them, the render thread computes their
//! value at each picture's time.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Fields a title's values may name, at most.
pub const MAX_TITLE_FIELDS: usize = 64;
/// Longest value of a field, in bytes.
pub const MAX_TITLE_VALUE: usize = 4096;
/// Clocks of a title (0 to 31).
pub const TITLE_CLOCKS: u8 = 32;
/// Longest clock, in milliseconds (100 hours).
pub const MAX_CLOCK_MS: u32 = 100 * 3600 * 1000;
/// Presets of a title, at most.
pub const MAX_TITLE_PRESETS: usize = 1000;
/// Longest name of a preset, in characters.
pub const MAX_PRESET_NAME: usize = 64;

/// The template of a title: one of VMA's, or a file of the operator's (ADR 0021 § 2).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleTemplate {
    Builtin(String),
    File(PathBuf),
}

/// A title's state: values set (the others are the template's defaults), clocks, animation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TitleState {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clocks: BTreeMap<u8, ClockState>,
    /// The last animation asked for (`TitleAnimate`), with its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation: Option<TitleAnimation>,
    /// Since when its tickers scroll (stream clock): its last entry animation; `None`: from
    /// the start of the stream clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticker_since_ns: Option<u64>,
    /// Saved sets of values (`SelectTitlePreset`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<TitlePreset>,
    /// The preset last recalled or saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<usize>,
    /// Where the title is drawn and how big.
    #[serde(default, skip_serializing_if = "TitlePosition::is_default")]
    pub position: TitlePosition,
    /// Fields hidden: the elements that show them are not drawn (`SetTextVisible`…).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden: BTreeSet<String>,
    /// Its template's fields and clocks, as its last layout read them (an event of
    /// `vma-control`): for the API (field numbers, the XML) and the shortcuts. Not in the
    /// project.
    #[serde(default, skip_serializing_if = "TemplateInfo::is_empty")]
    pub template: TemplateInfo,
    /// The data source its fields follow (Phase 8A step 8), kept in the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TitleSource>,
    /// Whom it is about: a team, a player (Phase 8B), kept in the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<crate::sport::TitleSubject>,
    /// What `vma-data` last read of it (an event): rows, columns, or why it could not. Not in
    /// the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<DataStatus>,
}

/// Where a data source is read from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataLocation {
    File(PathBuf),
    /// `http(s)://…`; a Google Sheets sharing link is read as its CSV export.
    Url(String),
}

/// How a data source is written (`Auto`: from its extension, else its content).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataFormat {
    #[default]
    Auto,
    Csv,
    Json,
    /// One row per line.
    Text,
    /// XLSX, XLS, ODS.
    Spreadsheet,
    /// XML and RSS: the elements at `path`, their children as columns.
    Xml,
}

/// A title's data source: where, how, which field follows which column, which row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleSource {
    pub location: DataLocation,
    #[serde(default)]
    pub format: DataFormat,
    /// Spreadsheet: the sheet (empty: the first).
    #[serde(default)]
    pub sheet: String,
    /// XML: the path of the row elements (`rss/channel/item`; empty: the root's children).
    #[serde(default)]
    pub path: String,
    /// The first row names the columns (else they are named `1`, `2`…).
    #[serde(default = "yes")]
    pub header: bool,
    /// Field → column.
    #[serde(default)]
    pub bindings: BTreeMap<String, String>,
    /// The row shown, from 0.
    #[serde(default)]
    pub row: usize,
    /// The next row every `auto_secs` seconds (0: by hand).
    #[serde(default)]
    pub auto_secs: u32,
    /// After the last row, the first (else it stays on the last).
    #[serde(default = "yes")]
    pub looping: bool,
    /// An address is read again every `refresh_secs` seconds.
    #[serde(default = "ten")]
    pub refresh_secs: u32,
}

fn yes() -> bool {
    true
}

fn ten() -> u32 {
    10
}

impl TitleSource {
    pub const MAX_AUTO_SECS: u32 = 3600;
    pub const REFRESH_SECS: std::ops::RangeInclusive<u32> = 2..=3600;

    /// A source by `location`, every other setting by default.
    pub fn new(location: DataLocation) -> Self {
        Self {
            location,
            format: DataFormat::Auto,
            sheet: String::new(),
            path: String::new(),
            header: true,
            bindings: BTreeMap::new(),
            row: 0,
            auto_secs: 0,
            looping: true,
            refresh_secs: 10,
        }
    }

    pub fn is_valid(&self) -> bool {
        let location = match &self.location {
            DataLocation::File(path) => !path.as_os_str().is_empty(),
            DataLocation::Url(url) => {
                let url = url.trim().to_ascii_lowercase();
                (url.starts_with("http://") || url.starts_with("https://")) && url.len() <= 2048
            }
        };
        location
            && self.sheet.len() <= 256
            && self.path.len() <= 256
            && self.bindings.len() <= MAX_TITLE_FIELDS
            && self
                .bindings
                .iter()
                .all(|(f, c)| valid_field_name(f) && !c.is_empty() && c.len() <= 256)
            && self.auto_secs <= Self::MAX_AUTO_SECS
            && Self::REFRESH_SECS.contains(&self.refresh_secs)
    }
}

/// What `vma-data` read of a source.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DataStatus {
    pub rows: usize,
    pub columns: Vec<String>,
    /// Why it could not be read (the last values read are kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What the layout read of a title's template.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TemplateInfo {
    pub fields: Vec<TitleField>,
    pub clocks: Vec<u8>,
    /// The show's data it names (`home.score`, `player.name`…, Phase 8B).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data: Vec<String>,
}

impl TemplateInfo {
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.clocks.is_empty() && self.data.is_empty()
    }

    /// Whether it is about a player (a sport title: its player is chosen).
    pub fn names_player(&self) -> bool {
        self.data.iter().any(|n| n.starts_with("player"))
    }
}

/// A field of a title's template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleField {
    pub name: String,
    pub kind: TitleFieldKind,
    pub default: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleFieldKind {
    Text,
    Image,
    Colour,
    Number,
}

impl TitleState {
    /// The value of field `name`: set, else its template's default (as written).
    pub fn value(&self, name: &str) -> Option<String> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .or_else(|| {
                self.template
                    .fields
                    .iter()
                    .find(|f| f.name.eq_ignore_ascii_case(name))
                    .map(|f| f.default.clone())
            })
    }
}

/// A saved set of a title's values.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TitlePreset {
    pub name: String,
    pub fields: BTreeMap<String, String>,
}

impl TitlePreset {
    pub fn is_valid(&self) -> bool {
        self.name.chars().count() <= MAX_PRESET_NAME
            && self.fields.len() <= MAX_TITLE_FIELDS
            && self
                .fields
                .iter()
                .all(|(k, v)| valid_field_name(k) && v.len() <= MAX_TITLE_VALUE)
    }
}

/// A title moved and scaled: `x`, `y` in pixels of its template's canvas (1920 × 1080 for
/// VMA's), `scale_pct` around the centre of its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitlePosition {
    pub x: i32,
    pub y: i32,
    pub scale_pct: u16,
}

impl Default for TitlePosition {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            scale_pct: 100,
        }
    }
}

impl TitlePosition {
    pub const MAX_OFFSET: i32 = 4000;
    pub const SCALE_PCT: std::ops::RangeInclusive<u16> = 10..=400;

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn is_valid(&self) -> bool {
        self.x.abs() <= Self::MAX_OFFSET
            && self.y.abs() <= Self::MAX_OFFSET
            && Self::SCALE_PCT.contains(&self.scale_pct)
    }
}

/// A clock: counts down (to zero, where it stays) or up from `base_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClockState {
    /// What « Reset » brings it back to.
    pub duration_ms: u32,
    /// Its value when it stopped, or when it started.
    pub base_ms: u32,
    /// Counts up (else down).
    #[serde(default)]
    pub up: bool,
    /// When it started (stream clock, ns); `None`: stopped.
    #[serde(default)]
    pub running_since_ns: Option<u64>,
    /// Counting up, it stays at this value (a period's end, Phase 8B).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_ms: Option<u32>,
}

impl ClockState {
    /// Its value at `at_ns` (stream clock).
    pub fn value_ms(&self, at_ns: u64) -> u32 {
        let Some(since) = self.running_since_ns else {
            return self.base_ms;
        };
        let elapsed = u32::try_from(at_ns.saturating_sub(since) / 1_000_000).unwrap_or(u32::MAX);
        if self.up {
            self.base_ms
                .saturating_add(elapsed)
                .min(self.limit_ms.unwrap_or(MAX_CLOCK_MS))
                .min(MAX_CLOCK_MS)
        } else {
            self.base_ms.saturating_sub(elapsed)
        }
    }

    pub fn running(&self) -> bool {
        self.running_since_ns.is_some()
    }

    /// Applies `action` at `at_ns` (`None`: not dated, refused when the action needs a time).
    pub fn apply(&mut self, action: ClockAction, at_ns: Option<u64>) -> Result<(), ClockError> {
        let now = || at_ns.ok_or(ClockError::NotDated);
        // Its value now, and the clock restarted from it if it runs.
        let rebase = |c: &mut ClockState, now: u64| {
            c.base_ms = c.value_ms(now);
            if c.running_since_ns.is_some() {
                c.running_since_ns = Some(now);
            }
        };
        match action {
            ClockAction::Set { ms } => {
                if ms > MAX_CLOCK_MS {
                    return Err(ClockError::TooLong(ms));
                }
                self.duration_ms = ms;
                self.base_ms = ms;
                if self.running_since_ns.is_some() {
                    self.running_since_ns = Some(now()?);
                }
            }
            ClockAction::Start => {
                if self.running_since_ns.is_none() {
                    self.running_since_ns = Some(now()?);
                }
            }
            ClockAction::Stop => {
                if self.running_since_ns.is_some() {
                    let now = now()?;
                    self.base_ms = self.value_ms(now);
                    self.running_since_ns = None;
                }
            }
            ClockAction::Toggle => {
                let now = now()?;
                if self.running_since_ns.is_some() {
                    self.base_ms = self.value_ms(now);
                    self.running_since_ns = None;
                } else {
                    self.running_since_ns = Some(now);
                }
            }
            ClockAction::Adjust { delta_ms } => {
                let base = match self.running_since_ns {
                    Some(_) => {
                        let now = now()?;
                        rebase(self, now);
                        self.base_ms
                    }
                    None => self.base_ms,
                };
                let adjusted = i64::from(base).saturating_add(delta_ms);
                self.base_ms =
                    u32::try_from(adjusted.clamp(0, i64::from(MAX_CLOCK_MS))).unwrap_or(0);
            }
            ClockAction::Reset => {
                self.base_ms = self.duration_ms;
                self.running_since_ns = None;
            }
            ClockAction::Value { ms } => {
                if ms > MAX_CLOCK_MS {
                    return Err(ClockError::TooLong(ms));
                }
                self.base_ms = ms;
                if self.running_since_ns.is_some() {
                    self.running_since_ns = Some(now()?);
                }
            }
            ClockAction::Direction { up } => {
                if self.running_since_ns.is_some() {
                    let now = now()?;
                    rebase(self, now);
                }
                self.up = up;
            }
        }
        Ok(())
    }
}

/// What a clock is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClockAction {
    /// Its duration and value (it keeps running or not).
    Set {
        ms: u32,
    },
    Start,
    Stop,
    /// Start if stopped, stop if running.
    Toggle,
    /// Its value plus `delta_ms` (negative: less), within 0 and the longest clock.
    Adjust {
        delta_ms: i64,
    },
    /// Back to its duration, stopped.
    Reset,
    /// Its value now (its duration kept; it keeps running or not).
    Value {
        ms: u32,
    },
    /// Counting up or down from its value now.
    Direction {
        up: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClockError {
    #[error("the clock command has no time (vma-control dates it)")]
    NotDated,
    #[error("clock of {0} ms is longer than 100 hours")]
    TooLong(u32),
}

/// An entry or exit animation (`TitleBeginAnimation` `TransitionIn` / `TransitionOut`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TitleMotion {
    In,
    Out,
}

/// An animation asked for, from `since_ns` (stream clock).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleAnimation {
    pub motion: TitleMotion,
    pub since_ns: u64,
}

/// A field name: letters, digits and `_`, 1 to 64 (as templates name them).
pub fn valid_field_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000_000;

    #[test]
    fn a_clock_counts_down_and_stops_at_zero() {
        let mut c = ClockState::default();
        c.apply(ClockAction::Set { ms: 60_000 }, None).unwrap();
        assert_eq!(c.value_ms(5 * S), 60_000, "stopped");
        c.apply(ClockAction::Start, Some(10 * S)).unwrap();
        assert_eq!(c.value_ms(10 * S + 1_500_000_000), 58_500);
        c.apply(ClockAction::Stop, Some(25 * S)).unwrap();
        assert_eq!(c.value_ms(100 * S), 45_000);
        c.apply(ClockAction::Start, Some(30 * S)).unwrap();
        assert_eq!(c.value_ms(200 * S), 0, "stays at zero");
        c.apply(ClockAction::Reset, None).unwrap();
        assert_eq!((c.value_ms(300 * S), c.running()), (60_000, false));
        // Its value changed, its duration kept, running on from the new value.
        c.apply(ClockAction::Start, Some(300 * S)).unwrap();
        c.apply(ClockAction::Value { ms: 10_000 }, Some(301 * S))
            .unwrap();
        assert_eq!(c.value_ms(303 * S), 8_000);
        assert_eq!(c.duration_ms, 60_000);
        assert_eq!(
            c.apply(ClockAction::Value { ms: 1 }, None),
            Err(ClockError::NotDated),
            "running: needs a date"
        );
    }

    #[test]
    fn a_clock_counts_up_is_adjusted_and_turned() {
        let mut c = ClockState::default();
        c.apply(ClockAction::Direction { up: true }, None).unwrap();
        c.apply(ClockAction::Toggle, Some(0)).unwrap();
        assert_eq!(c.value_ms(90 * S), 90_000);
        c.apply(ClockAction::Adjust { delta_ms: -30_000 }, Some(90 * S))
            .unwrap();
        assert_eq!(c.value_ms(100 * S), 70_000, "60 s at 90 s, then 10 s more");
        c.apply(ClockAction::Direction { up: false }, Some(100 * S))
            .unwrap();
        assert_eq!(c.value_ms(110 * S), 60_000);
        c.apply(
            ClockAction::Adjust {
                delta_ms: -1_000_000,
            },
            Some(110 * S),
        )
        .unwrap();
        assert_eq!(c.value_ms(111 * S), 0, "never below zero");
        assert_eq!(c.apply(ClockAction::Start, None), Ok(()), "already running");
        c.apply(ClockAction::Stop, Some(120 * S)).unwrap();
        assert_eq!(c.apply(ClockAction::Start, None), Err(ClockError::NotDated));
        assert_eq!(
            c.apply(
                ClockAction::Set {
                    ms: MAX_CLOCK_MS + 1
                },
                None
            ),
            Err(ClockError::TooLong(MAX_CLOCK_MS + 1))
        );
    }
}
