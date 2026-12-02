//! The quads of a title, as the GPU draws them (`title.wgsl` in `vma-compositor`): one
//! definition for the layout here and the renderer there.

use bytemuck::{Pod, Zeroable};

/// What an instance draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum InstanceKind {
    Rect = 0,
    Glyph = 1,
    Image = 2,
    ClockDigit = 3,
}

/// Which digit of a clock a cell shows (shader `clock_digit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DigitRole {
    TotalMinutesHundreds = 0,
    TotalMinutesTens = 1,
    TotalMinutesUnits = 2,
    MinuteTens = 3,
    MinuteUnits = 4,
    HourTens = 5,
    HourUnits = 6,
    SecondTens = 7,
    SecondUnits = 8,
    Tenths = 9,
    Hundredths = 10,
}

/// The flag of a digit cell left blank when it is a leading zero.
pub const BLANK_LEADING_ZERO: u32 = 0x40;

/// One quad of a title (matches `Instance` in `title.wgsl`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct TitleInstance {
    /// x, y, w, h in pixels of the layer; a clock digit: the cell's left, the baseline, the
    /// cell's width.
    pub rect: [f32; 4],
    /// Glyph or image: atlas x, y, w, h (texels); rectangle: its outline colour.
    pub uv: [f32; 4],
    /// R'G'B' and alpha, straight, 0–1.
    pub colour: [f32; 4],
    /// Gradient end colour.
    pub colour2: [f32; 4],
    /// Rectangle: radius, outline width, gradient (0 none, 1 down, 2 right).
    pub params: [f32; 4],
    /// Kind, group, clock (a glyph: its ticker plus one, 0 for none), digit
    /// (`set << 8 | role | flags`).
    pub ids: [u32; 4],
}

impl TitleInstance {
    /// A rectangle, rounded by `radius`.
    pub fn rect(rect: [f32; 4], colour: [f32; 4], radius: f32, group: u32) -> Self {
        Self {
            rect,
            uv: [0.0; 4],
            colour,
            colour2: colour,
            params: [radius, 0.0, 0.0, 0.0],
            ids: [InstanceKind::Rect as u32, group, 0, 0],
        }
    }

    /// A glyph of the atlas at `rect` (its size in pixels is its size in texels).
    pub fn glyph(rect: [f32; 4], atlas: [f32; 4], colour: [f32; 4], group: u32) -> Self {
        Self {
            rect,
            uv: atlas,
            colour,
            colour2: colour,
            params: [0.0; 4],
            ids: [InstanceKind::Glyph as u32, group, 0, 0],
        }
    }

    /// This glyph scrolled by ticker `n` (0 to 3) and clipped to its box.
    pub fn in_ticker(mut self, n: u32) -> Self {
        self.ids[2] = n + 1;
        self
    }

    /// A picture of the image atlas, `opacity` 0–1.
    pub fn image(rect: [f32; 4], atlas: [f32; 4], opacity: f32, group: u32) -> Self {
        Self {
            rect,
            uv: atlas,
            colour: [1.0, 1.0, 1.0, opacity],
            colour2: [0.0; 4],
            params: [0.0; 4],
            ids: [InstanceKind::Image as u32, group, 0, 0],
        }
    }

    /// One digit of clock `clock`: the cell starting at `left`, `width` wide, on `baseline`,
    /// glyphs of digit set `set`.
    #[allow(clippy::too_many_arguments)]
    pub fn clock_digit(
        left: f32,
        baseline: f32,
        width: f32,
        clock: u32,
        set: u32,
        role: DigitRole,
        blank_leading_zero: bool,
        colour: [f32; 4],
        group: u32,
    ) -> Self {
        let flags = if blank_leading_zero {
            BLANK_LEADING_ZERO
        } else {
            0
        };
        Self {
            rect: [left, baseline, width, 0.0],
            uv: [0.0; 4],
            colour,
            colour2: colour,
            params: [0.0; 4],
            ids: [
                InstanceKind::ClockDigit as u32,
                group,
                clock,
                (set << 8) | role as u32 | flags,
            ],
        }
    }
}
