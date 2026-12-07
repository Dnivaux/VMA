//! A template with its values, laid out at the master resolution (ADR 0021 § 3–4): the quads
//! the GPU draws, each group's box (where a wipe runs), the glyphs of the clocks' digits. Done
//! on the titles' thread when a value, the template or the resolution changes.

use std::path::Path;

use crate::atlas::{Atlas, AtlasFull, quantise};
use crate::fonts::{FontId, Fonts};
use crate::images::{ImageAtlas, ImageError};
use crate::layout::{Align, BoxPx, Fit, TextStyle, VAlign, advance, layout};
use crate::quad::{DigitRole, TitleInstance};
use crate::template::{
    ClockFormat, Data, Element, FitSpec, Gradient, HAlign, MAX_GROUPS, MAX_TICKERS, Template,
    TickerElement, VAlignSpec, Values, parse_colour,
};

/// Glyph sets of clocks a title may use (font and size).
pub const MAX_DIGIT_SETS: usize = 4;

/// The glyphs of a clock's digits in one font and size: 0–9, `:`, `.`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DigitSet {
    /// Atlas x, y, w, h.
    pub uv: [[f32; 4]; 12],
    /// Left and top bearing (pixels), advance.
    pub bearing: [[f32; 4]; 12],
    key: (u16, u16),
}

/// Copies of a ticker's text laid out, at most (a short text in a wide box).
const MAX_TICKER_COPIES: usize = 32;

/// A ticker laid out: its text starts at the right edge of its box and goes left at `speed`;
/// copies follow every `period` pixels. The render thread moves it by [`Ticker::shift`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Ticker {
    /// Where it shows (x, y, w, h, pixels of the layer): the glyphs are clipped to it.
    pub area: [f32; 4],
    /// Pixels between two starts of the text (its width and the gap).
    pub period: f32,
    /// Pixels per second.
    pub speed: f32,
}

impl Ticker {
    /// How far left the text has gone `elapsed_ns` after it started, in pixels: the copies
    /// laid out repeat every `period` once the first one has crossed the box.
    pub fn shift(&self, elapsed_ns: u64) -> f32 {
        let travelled = elapsed_ns as f64 / 1e9 * f64::from(self.speed);
        let entry = f64::from(self.area[2]);
        let period = f64::from(self.period);
        if travelled < entry || period <= 0.0 {
            return travelled as f32;
        }
        (entry + (travelled - entry) % period) as f32
    }
}

/// A title laid out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Built {
    pub quads: Vec<TitleInstance>,
    /// x, y, w, h of each group (union of its elements' boxes).
    pub group_boxes: [[f32; 4]; MAX_GROUPS],
    pub digit_sets: Vec<DigitSet>,
    /// The tickers, in the order of the template (a glyph's ticker is its place here).
    pub tickers: Vec<Ticker>,
    /// What could not be drawn (a colour, an image), for the title's settings.
    pub problems: Vec<String>,
}

/// The atlases a title's glyphs and images go to.
#[derive(Debug)]
pub struct Atlases<'a> {
    pub glyphs: &'a mut Atlas,
    pub images: &'a mut ImageAtlas,
}

/// Lays `template` out with `values` at `width` × `height` pixels. A full glyph atlas stops it
/// (the caller clears the atlases and lays every title out again).
pub fn build(
    template: &Template,
    values: &Values,
    data: &dyn Data,
    fonts: &Fonts,
    atlases: Atlases<'_>,
    width: u32,
    height: u32,
) -> Result<Built, AtlasFull> {
    let Atlases { glyphs, images } = atlases;
    let sx = width as f32 / template.canvas[0];
    let sy = height as f32 / template.canvas[1];
    let scaled = |a: [f32; 4]| [a[0] * sx, a[1] * sy, a[2] * sx, a[3] * sy];
    let groups = template.groups();
    let group_of = |name: &str| groups.iter().position(|g| *g == name).unwrap_or(0) as u32;
    let mut built = Built::default();
    let mut boxes: [Option<[f32; 4]>; MAX_GROUPS] = [None; MAX_GROUPS];
    let fill = |v: &str| values.fill(template, v, data);
    let colour = |v: &str, problems: &mut Vec<String>| {
        let text = fill(v);
        let c = parse_colour(&text);
        if c.is_none() {
            problems.push(format!("couleur illisible : {text:?}"));
        }
        c
    };
    for element in &template.elements {
        let (area, group) = match element {
            Element::Rect(r) => (scaled(r.area), group_of(&r.group)),
            Element::Text(t) => (scaled(t.area), group_of(&t.group)),
            Element::Image(i) => (scaled(i.area), group_of(&i.group)),
            Element::Clock(c) => (scaled(c.area), group_of(&c.group)),
            Element::Ticker(t) => (scaled(t.area), group_of(&t.group)),
        };
        if let Some(slot) = boxes.get_mut(group as usize) {
            *slot = Some(match *slot {
                None => area,
                Some(b) => {
                    let (x0, y0) = (b[0].min(area[0]), b[1].min(area[1]));
                    let x1 = (b[0] + b[2]).max(area[0] + area[2]);
                    let y1 = (b[1] + b[3]).max(area[1] + area[3]);
                    [x0, y0, x1 - x0, y1 - y0]
                }
            });
        }
        match element {
            Element::Rect(r) => {
                let Some(c) = colour(&r.fill, &mut built.problems) else {
                    continue;
                };
                let mut quad = TitleInstance::rect(area, c, r.radius * sy, group);
                if let (Some(g), Some(end)) = (r.gradient, r.fill2.as_deref())
                    && let Some(c2) = colour(end, &mut built.problems)
                {
                    quad.colour2 = c2;
                    quad.params[2] = match g {
                        Gradient::Down => 1.0,
                        Gradient::Right => 2.0,
                    };
                }
                if let Some(outline) = r.outline.as_deref()
                    && let Some(c) = colour(outline, &mut built.problems)
                {
                    quad.uv = c;
                    quad.params[1] = r.outline_width * sy;
                }
                built.quads.push(quad);
            }
            Element::Text(t) => {
                let Some(c) = colour(&t.colour, &mut built.problems) else {
                    continue;
                };
                let style = TextStyle {
                    font: fonts.find_or_default(&fill(&t.font)),
                    size_px: t.size * sy,
                    align: align(t.align),
                    valign: match t.valign {
                        VAlignSpec::Top => VAlign::Top,
                        VAlignSpec::Middle => VAlign::Middle,
                        VAlignSpec::Bottom => VAlign::Bottom,
                    },
                    fit: match t.fit {
                        FitSpec::Shrink => Fit::default(),
                        FitSpec::Clip => Fit::Clip,
                        FitSpec::Wrap => Fit::Wrap {
                            max_lines: t.max_lines,
                        },
                    },
                    uppercase: t.uppercase,
                    line_height: 1.2,
                };
                let text = fill(&t.value);
                let laid = layout(fonts, glyphs, &text, boxed(area), &style)?;
                for q in laid.quads {
                    let r = q.region;
                    built.quads.push(TitleInstance::glyph(
                        [q.x, q.y, f32::from(r.w), f32::from(r.h)],
                        [
                            f32::from(r.x),
                            f32::from(r.y),
                            f32::from(r.w),
                            f32::from(r.h),
                        ],
                        c,
                        group,
                    ));
                }
            }
            Element::Image(i) => {
                let file = fill(&i.value);
                let file = file.trim();
                if file.is_empty() {
                    continue;
                }
                match images.place(Path::new(file), area, i.fit) {
                    Ok(Some(placed)) => built.quads.push(TitleInstance::image(
                        placed.rect,
                        placed.atlas,
                        1.0,
                        group,
                    )),
                    Ok(None) => {}
                    Err(ImageError::Full) => built.problems.push("trop d'images".into()),
                    Err(e) => built.problems.push(e.to_string()),
                }
            }
            Element::Clock(c) => {
                let Some(colour) = colour(&c.colour, &mut built.problems) else {
                    continue;
                };
                let font = fonts.find_or_default(&fill(&c.font));
                let px = c.size * sy;
                let Some(set) = digit_set(&mut built.digit_sets, fonts, glyphs, font, px)? else {
                    built
                        .problems
                        .push("plus de 4 polices ou tailles de chrono".into());
                    continue;
                };
                clock_quads(
                    &mut built, fonts, glyphs, font, px, set, c, area, colour, group,
                )?;
            }
            Element::Ticker(t) => {
                let Some(colour) = colour(&t.colour, &mut built.problems) else {
                    continue;
                };
                let text = fill(&t.value);
                let separator = fill(&t.separator);
                let font = fonts.find_or_default(&fill(&t.font));
                ticker_quads(
                    &mut built,
                    fonts,
                    glyphs,
                    TickerText {
                        element: t,
                        text: &text,
                        separator: &separator,
                        font,
                    },
                    area,
                    [sx, sy],
                    colour,
                    group,
                )?;
            }
        }
    }
    for (slot, b) in built.group_boxes.iter_mut().zip(boxes) {
        *slot = b.unwrap_or_default();
    }
    Ok(built)
}

/// A ticker's text, filled in.
struct TickerText<'a> {
    element: &'a TickerElement,
    text: &'a str,
    separator: &'a str,
    font: FontId,
}

/// A ticker's glyphs: its text on one line from the right edge of `area`, then copies every
/// period, enough to fill the box while the first ones leave it.
#[allow(clippy::too_many_arguments)]
fn ticker_quads(
    built: &mut Built,
    fonts: &Fonts,
    glyphs: &mut Atlas,
    ticker: TickerText<'_>,
    area: [f32; 4],
    scale: [f32; 2],
    colour: [f32; 4],
    group: u32,
) -> Result<(), AtlasFull> {
    let TickerText {
        element: t,
        text,
        separator,
        font,
    } = ticker;
    if built.tickers.len() >= MAX_TICKERS {
        return Ok(());
    }
    let line = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
        .chars()
        .take(crate::layout::MAX_TEXT_CHARS)
        .collect::<String>();
    let index = built.tickers.len() as u32;
    let px = t.size * scale[1];
    let style = TextStyle {
        fit: Fit::Clip,
        uppercase: t.uppercase,
        ..TextStyle::new(font, px)
    };
    // One line, as wide as it needs, from x = 0.
    let wide = BoxPx {
        x: 0.0,
        y: area[1],
        w: 1.0e7,
        h: area[3],
    };
    let laid = layout(fonts, glyphs, &line, wide, &style)?;
    let shown = if t.uppercase {
        line.to_uppercase()
    } else {
        line.clone()
    };
    let width = advance(fonts, font, &shown, px).ceil();
    let period = (width + t.gap * scale[0]).max(1.0);
    built.tickers.push(Ticker {
        area,
        period,
        speed: t.speed * scale[0],
    });
    if laid.quads.is_empty() {
        return Ok(());
    }
    let copies = ((area[2] / period).ceil() as usize + 2).min(MAX_TICKER_COPIES);
    let start = area[0] + area[2];
    for k in 0..copies {
        let x0 = start + k as f32 * period;
        for q in &laid.quads {
            let r = q.region;
            built.quads.push(
                TitleInstance::glyph(
                    [x0 + q.x, q.y, f32::from(r.w), f32::from(r.h)],
                    [
                        f32::from(r.x),
                        f32::from(r.y),
                        f32::from(r.w),
                        f32::from(r.h),
                    ],
                    colour,
                    group,
                )
                .in_ticker(index),
            );
        }
    }
    Ok(())
}

fn align(a: HAlign) -> Align {
    match a {
        HAlign::Left => Align::Left,
        HAlign::Center => Align::Center,
        HAlign::Right => Align::Right,
    }
}

fn boxed(a: [f32; 4]) -> BoxPx {
    BoxPx {
        x: a[0],
        y: a[1],
        w: a[2],
        h: a[3],
    }
}

/// The characters of a digit set, in its order.
const DIGIT_CHARS: [&str; 12] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", ":", "."];

/// The set of `font` at `px`, made on its first use; `None` past [`MAX_DIGIT_SETS`].
fn digit_set(
    sets: &mut Vec<DigitSet>,
    fonts: &Fonts,
    glyphs: &mut Atlas,
    font: FontId,
    px: f32,
) -> Result<Option<u32>, AtlasFull> {
    let key = (font_index(font), quantise(px));
    if let Some(n) = sets.iter().position(|s| s.key == key) {
        return Ok(Some(n as u32));
    }
    if sets.len() >= MAX_DIGIT_SETS {
        return Ok(None);
    }
    let mut set = DigitSet {
        key,
        ..DigitSet::default()
    };
    let wide = BoxPx {
        x: 0.0,
        y: 0.0,
        w: 100_000.0,
        h: 10_000.0,
    };
    let style = TextStyle {
        fit: Fit::Clip,
        ..TextStyle::new(font, px)
    };
    for (k, c) in DIGIT_CHARS.iter().enumerate() {
        let laid = layout(fonts, glyphs, c, wide, &style)?;
        let adv = advance(fonts, font, c, px);
        if let (Some(q), Some(uv), Some(b)) = (
            laid.quads.first(),
            set.uv.get_mut(k),
            set.bearing.get_mut(k),
        ) {
            let r = q.region;
            *uv = [
                f32::from(r.x),
                f32::from(r.y),
                f32::from(r.w),
                f32::from(r.h),
            ];
            *b = [f32::from(r.left), f32::from(r.top), adv, 0.0];
        }
    }
    sets.push(set);
    Ok(Some(sets.len() as u32 - 1))
}

fn font_index(font: FontId) -> u16 {
    font.0
}

/// What a clock writes, cell by cell: a digit (its role, blank when a leading zero) or a
/// separator (index in the digit set: 10 `:`, 11 `.`).
enum Cell {
    Digit(DigitRole, bool),
    Separator(usize),
}

fn cells(format: ClockFormat) -> Vec<Cell> {
    use Cell::{Digit, Separator};
    use DigitRole::*;
    let minutes = |blank| {
        vec![
            Digit(TotalMinutesTens, blank),
            Digit(TotalMinutesUnits, false),
        ]
    };
    let seconds = || {
        vec![
            Separator(10),
            Digit(SecondTens, false),
            Digit(SecondUnits, false),
        ]
    };
    let tenths = || vec![Separator(11), Digit(Tenths, false)];
    let mut out = Vec::new();
    match format {
        ClockFormat::MmSs | ClockFormat::MSs | ClockFormat::MmSsD | ClockFormat::MSsD => {
            out.extend(minutes(matches!(
                format,
                ClockFormat::MSs | ClockFormat::MSsD
            )));
            out.extend(seconds());
            if matches!(format, ClockFormat::MmSsD | ClockFormat::MSsD) {
                out.extend(tenths());
            }
        }
        ClockFormat::HhMmSs | ClockFormat::HMmSs => {
            out.push(Digit(HourTens, format == ClockFormat::HMmSs));
            out.push(Digit(HourUnits, false));
            out.push(Separator(10));
            out.push(Digit(MinuteTens, false));
            out.push(Digit(MinuteUnits, false));
            out.extend(seconds());
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn clock_quads(
    built: &mut Built,
    fonts: &Fonts,
    _glyphs: &mut Atlas,
    font: FontId,
    px: f32,
    set: u32,
    clock: &crate::template::ClockElement,
    area: [f32; 4],
    colour: [f32; 4],
    group: u32,
) -> Result<(), AtlasFull> {
    let Some(digits) = built.digit_sets.get(set as usize).copied() else {
        return Ok(());
    };
    // Every digit in a cell as wide as the widest: the clock does not dance.
    let cell = digits
        .bearing
        .iter()
        .take(10)
        .map(|b| b[2])
        .fold(0.0, f32::max)
        .ceil();
    let layout_cells = cells(clock.format);
    let width: f32 = layout_cells
        .iter()
        .map(|c| match c {
            Cell::Digit(..) => cell,
            Cell::Separator(k) => digits.bearing.get(*k).map_or(0.0, |b| b[2]).ceil(),
        })
        .sum();
    let m = fonts.line_metrics(font, px);
    let baseline = (area[1] + (area[3] + m.ascent + m.descent) / 2.0).round();
    let mut x = match clock.align {
        HAlign::Left => area[0],
        HAlign::Center => area[0] + (area[2] - width) / 2.0,
        HAlign::Right => area[0] + area[2] - width,
    }
    .round();
    for c in layout_cells {
        match c {
            Cell::Digit(role, blank) => {
                built.quads.push(TitleInstance::clock_digit(
                    x,
                    baseline,
                    cell,
                    u32::from(clock.slot()),
                    set,
                    role,
                    blank,
                    colour,
                    group,
                ));
                x += cell;
            }
            Cell::Separator(k) => {
                let (Some(uv), Some(b)) = (digits.uv.get(k), digits.bearing.get(k)) else {
                    continue;
                };
                built.quads.push(TitleInstance::glyph(
                    [x + b[0], baseline - b[1], uv[2], uv[3]],
                    *uv,
                    colour,
                    group,
                ));
                x += b[2].ceil();
            }
        }
    }
    Ok(())
}
