//! The fonts of the titles (ADR 0021 § 5): Barlow (SIL OFL 1.1) and Ubuntu Light (egui's,
//! Ubuntu Font Licence 1.0) in the binary, and the operator's own font files.

use std::borrow::Cow;

use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider as _};

/// A font of a [`Fonts`] set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontId(pub(crate) u16);

/// The fonts in the binary, by the name a template gives.
pub const BUILTIN: [(&str, &[u8]); 6] = [
    ("Barlow", include_bytes!("../fonts/Barlow-Regular.ttf")),
    (
        "Barlow SemiBold",
        include_bytes!("../fonts/Barlow-SemiBold.ttf"),
    ),
    ("Barlow Bold", include_bytes!("../fonts/Barlow-Bold.ttf")),
    (
        "Barlow Condensed SemiBold",
        include_bytes!("../fonts/BarlowCondensed-SemiBold.ttf"),
    ),
    (
        "Barlow Condensed Bold",
        include_bytes!("../fonts/BarlowCondensed-Bold.ttf"),
    ),
    ("Ubuntu Light", epaint_default_fonts::UBUNTU_LIGHT),
];

/// The font of a text that names none, or names one that is not there.
pub const DEFAULT_FONT: &str = "Barlow SemiBold";

/// Fonts of a set, at most (the binary's and the operator's).
pub const MAX_FONTS: usize = 64;

/// Largest font file read, in bytes.
pub const MAX_FONT_BYTES: usize = 32 << 20;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FontError {
    #[error("not a font file (TrueType or OpenType)")]
    NotAFont,
    #[error("font file larger than {} MiB", MAX_FONT_BYTES >> 20)]
    TooLarge,
    #[error("too many fonts (at most {MAX_FONTS})")]
    TooMany,
}

struct Face {
    name: String,
    data: Cow<'static, [u8]>,
    /// Parsed shaping tables (GSUB, GPOS).
    shaper: harfrust::ShaperData,
    units_per_em: f32,
}

/// Line metrics of a font at a size, in pixels (`descent` negative, below the baseline).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineMetrics {
    pub ascent: f32,
    pub descent: f32,
}

/// The fonts titles can use.
pub struct Fonts {
    faces: Vec<Face>,
}

impl std::fmt::Debug for Fonts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.faces.iter().map(|face| &face.name))
            .finish()
    }
}

impl Fonts {
    /// The fonts in the binary.
    pub fn builtin() -> Self {
        let mut fonts = Self { faces: Vec::new() };
        for (name, data) in BUILTIN {
            // Only a broken file in `fonts/` could fail, which the tests would see.
            if let Err(e) = fonts.push(name, Cow::Borrowed(data)) {
                tracing::error!(font = name, error = %e, "a font of the binary does not load");
            }
        }
        fonts
    }

    /// Adds the operator's font file, named `name` (a name already there is replaced).
    pub fn add(&mut self, name: &str, data: Vec<u8>) -> Result<FontId, FontError> {
        if data.len() > MAX_FONT_BYTES {
            return Err(FontError::TooLarge);
        }
        if let Some(id) = self.find(name) {
            let face = face_of(name, Cow::Owned(data))?;
            if let Some(slot) = self.faces.get_mut(usize::from(id.0)) {
                *slot = face;
            }
            return Ok(id);
        }
        self.push(name, Cow::Owned(data))
    }

    fn push(&mut self, name: &str, data: Cow<'static, [u8]>) -> Result<FontId, FontError> {
        if self.faces.len() >= MAX_FONTS {
            return Err(FontError::TooMany);
        }
        let face = face_of(name, data)?;
        let id = FontId(u16::try_from(self.faces.len()).map_err(|_| FontError::TooMany)?);
        self.faces.push(face);
        Ok(id)
    }

    /// The font named `name` (any case).
    pub fn find(&self, name: &str) -> Option<FontId> {
        self.faces
            .iter()
            .position(|f| f.name.eq_ignore_ascii_case(name.trim()))
            .and_then(|i| u16::try_from(i).ok())
            .map(FontId)
    }

    /// The font named `name`, else [`DEFAULT_FONT`], else the first.
    pub fn find_or_default(&self, name: &str) -> FontId {
        self.find(name)
            .or_else(|| self.find(DEFAULT_FONT))
            .unwrap_or(FontId(0))
    }

    /// The names of the fonts, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.faces.iter().map(|f| f.name.as_str())
    }

    pub(crate) fn font_ref(&self, id: FontId) -> Option<FontRef<'_>> {
        self.face(id).and_then(|f| FontRef::new(&f.data).ok())
    }

    pub(crate) fn shaper_data(&self, id: FontId) -> Option<&harfrust::ShaperData> {
        self.face(id).map(|f| &f.shaper)
    }

    pub(crate) fn units_per_em(&self, id: FontId) -> f32 {
        self.face(id).map_or(1000.0, |f| f.units_per_em)
    }

    /// Ascent and descent of `font` at `px` pixels.
    pub fn line_metrics(&self, font: FontId, px: f32) -> LineMetrics {
        match self.font_ref(font) {
            Some(f) => {
                let m = f.metrics(Size::new(px), LocationRef::default());
                LineMetrics {
                    ascent: m.ascent,
                    descent: m.descent,
                }
            }
            None => LineMetrics {
                ascent: px * 0.8,
                descent: -px * 0.2,
            },
        }
    }

    fn face(&self, id: FontId) -> Option<&Face> {
        self.faces.get(usize::from(id.0))
    }
}

fn face_of(name: &str, data: Cow<'static, [u8]>) -> Result<Face, FontError> {
    let font = FontRef::new(&data).map_err(|_| FontError::NotAFont)?;
    let units_per_em = font
        .metrics(Size::unscaled(), LocationRef::default())
        .units_per_em;
    if units_per_em == 0 || font.charmap().map('A').is_none() {
        return Err(FontError::NotAFont);
    }
    let shaper = harfrust::ShaperData::new(&font);
    Ok(Face {
        name: name.trim().to_owned(),
        data,
        shaper,
        units_per_em: f32::from(units_per_em),
    })
}
