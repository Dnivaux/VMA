//! Fonts, shaping, atlas and layout of the native titles (Phase 8A step 2, ADR 0021).
//! Golden picture: `tests/golden/titles_text.png`; after an intentional visual change:
//! `VMA_UPDATE_GOLDEN=1 cargo nextest run -p vma-titles`, then look at the picture.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use vma_titles::{
    Align, Atlas, AtlasFull, BoxPx, Fit, FontError, Fonts, GlyphKey, TextStyle, VAlign, layout,
    paint,
};

fn area(x: f32, y: f32, w: f32, h: f32) -> BoxPx {
    BoxPx { x, y, w, h }
}

/// Right edge of the glyphs laid out.
fn right(l: &vma_titles::TextLayout) -> f32 {
    l.quads
        .iter()
        .map(|q| q.x + f32::from(q.region.w))
        .fold(f32::MIN, f32::max)
}

fn left(l: &vma_titles::TextLayout) -> f32 {
    l.quads.iter().map(|q| q.x).fold(f32::MAX, f32::min)
}

#[test]
fn the_fonts_of_the_binary_load_and_others_are_checked() {
    let mut fonts = Fonts::builtin();
    let names: Vec<&str> = fonts.names().collect();
    assert_eq!(names.len(), vma_titles::BUILTIN.len(), "{names:?}");
    assert!(fonts.find("barlow condensed bold").is_some(), "any case");
    assert_eq!(
        fonts.find_or_default("Comic Sans"),
        fonts.find(vma_titles::DEFAULT_FONT).unwrap()
    );
    assert_eq!(
        fonts.add("Mienne", b"not a font".to_vec()),
        Err(FontError::NotAFont)
    );
    // The operator's font: a copy of Barlow under another name, then replaced.
    let barlow = include_bytes!("../fonts/Barlow-Bold.ttf").to_vec();
    let id = fonts.add("Mienne", barlow.clone()).unwrap();
    assert_eq!(
        fonts.add("mienne", barlow).unwrap(),
        id,
        "same name: replaced"
    );
    assert_eq!(fonts.names().count(), vma_titles::BUILTIN.len() + 1);
}

#[test]
fn shaping_applies_the_fonts_kerning() {
    use skrifa::MetadataProvider as _;
    let fonts = Fonts::builtin();
    let font = fonts.find("Barlow").unwrap();
    let mut atlas = Atlas::new();
    let style = TextStyle {
        align: Align::Left,
        fit: Fit::Clip,
        ..TextStyle::new(font, 200.0)
    };
    let l = layout(
        &fonts,
        &mut atlas,
        "AV",
        area(0.0, 0.0, 4000.0, 400.0),
        &style,
    )
    .unwrap();
    // Pen positions of A and V (the quads are offset by each glyph's left bearing).
    let pen = |n: usize| l.quads[n].x - f32::from(l.quads[n].region.left);
    let data = include_bytes!("../fonts/Barlow-Regular.ttf");
    let face = skrifa::FontRef::new(data).unwrap();
    let a = face.charmap().map('A').unwrap();
    let advance = face
        .glyph_metrics(
            skrifa::instance::Size::new(200.0),
            skrifa::instance::LocationRef::default(),
        )
        .advance_width(a)
        .unwrap();
    let kerned = pen(1) - pen(0);
    assert!(
        kerned < advance - 2.0,
        "V at {kerned}, A's advance {advance}"
    );
}

#[test]
fn the_atlas_keeps_a_glyph_once_and_says_when_full() {
    let fonts = Fonts::builtin();
    let font = fonts.find("Barlow Bold").unwrap();
    let mut atlas = Atlas::new();
    let style = TextStyle::new(font, 48.0);
    let a = area(0.0, 0.0, 2000.0, 100.0);
    layout(&fonts, &mut atlas, "Élodie", a, &style).unwrap();
    let after_first = atlas.len();
    assert!(atlas.take_dirty().is_some());
    layout(&fonts, &mut atlas, "Élodie", a, &style).unwrap();
    assert_eq!(atlas.len(), after_first, "nothing new");
    assert!(atlas.take_dirty().is_none(), "nothing to copy again");
    // A space draws nothing.
    let space = layout(&fonts, &mut atlas, " ", a, &style).unwrap();
    assert!(space.quads.is_empty());

    // Huge glyphs until there is no room left; cleared, there is room again.
    let mut full = false;
    for (n, c) in ('A'..='Z').cycle().take(400).enumerate() {
        let key = GlyphKey::new(font, 400.0 + n as f32, u32::from(c));
        match atlas.glyph(&fonts, key) {
            Ok(_) => {}
            Err(AtlasFull) => {
                full = true;
                break;
            }
        }
    }
    assert!(full, "the atlas fills up");
    let generation = atlas.generation();
    atlas.clear();
    assert_eq!(atlas.generation(), generation + 1);
    assert!(atlas.is_empty());
    assert!(layout(&fonts, &mut atlas, "Élodie", a, &style).is_ok());
}

#[test]
fn a_long_name_shrinks_then_is_cut() {
    let fonts = Fonts::builtin();
    let font = fonts.find("Barlow SemiBold").unwrap();
    let mut atlas = Atlas::new();
    let style = TextStyle::new(font, 60.0);
    let narrow = area(100.0, 0.0, 400.0, 80.0);
    // A little too long: smaller, whole, inside the box.
    let l = layout(&fonts, &mut atlas, "Jean-Baptiste Martin", narrow, &style).unwrap();
    assert!(l.size_px < 60.0 && l.size_px >= 30.0, "{}", l.size_px);
    assert!(!l.truncated);
    assert!(
        left(&l) >= 100.0 && right(&l) <= 500.5,
        "{} {}",
        left(&l),
        right(&l)
    );
    // Far too long: half size, then « … ».
    let l = layout(
        &fonts,
        &mut atlas,
        "Maximilien-Alexandre de La Rochefoucauld-Montmorency",
        narrow,
        &style,
    )
    .unwrap();
    assert!((l.size_px - 30.0).abs() < 0.01, "{}", l.size_px);
    assert!(l.truncated);
    assert!(right(&l) <= 500.5, "{}", right(&l));
}

#[test]
fn text_wraps_on_at_most_its_lines() {
    let fonts = Fonts::builtin();
    let font = fonts.find("Barlow").unwrap();
    let mut atlas = Atlas::new();
    let style = TextStyle {
        fit: Fit::Wrap { max_lines: 2 },
        ..TextStyle::new(font, 40.0)
    };
    let box_ = area(0.0, 0.0, 500.0, 200.0);
    let text = "Le match reprend après la pause, les deux équipes sont sur le terrain";
    let l = layout(&fonts, &mut atlas, text, box_, &style).unwrap();
    assert_eq!(l.lines, 2);
    assert!(l.truncated, "too long for two lines");
    assert!(right(&l) <= 500.5);
    let three = TextStyle {
        fit: Fit::Wrap { max_lines: 3 },
        ..style
    };
    let l = layout(&fonts, &mut atlas, "Un deux trois", box_, &three).unwrap();
    assert_eq!(l.lines, 1, "short enough for one");
    assert!(!l.truncated);
    // Explicit lines.
    let l = layout(&fonts, &mut atlas, "Domicile\nVisiteur", box_, &three).unwrap();
    assert_eq!(l.lines, 2);
}

#[test]
fn uppercase_keeps_the_accents_and_alignment_places_the_line() {
    let fonts = Fonts::builtin();
    let font = fonts.find("Barlow Condensed Bold").unwrap();
    let mut atlas = Atlas::new();
    let box_ = area(0.0, 0.0, 1000.0, 100.0);
    let lower = TextStyle::new(font, 50.0);
    let upper = TextStyle {
        uppercase: true,
        ..lower
    };
    let a = layout(&fonts, &mut atlas, "élodie", box_, &upper).unwrap();
    let b = layout(&fonts, &mut atlas, "ÉLODIE", box_, &lower).unwrap();
    assert_eq!(a.quads, b.quads, "the same glyphs");
    for (align, expect) in [(Align::Left, 0.0), (Align::Right, 1000.0)] {
        let style = TextStyle { align, ..lower };
        let l = layout(&fonts, &mut atlas, "Score", box_, &style).unwrap();
        let edge = if align == Align::Left {
            left(&l)
        } else {
            right(&l)
        };
        assert!((edge - expect).abs() < 6.0, "{align:?}: {edge}");
    }
    let centred = TextStyle {
        align: Align::Center,
        valign: VAlign::Middle,
        ..lower
    };
    let l = layout(&fonts, &mut atlas, "Score", box_, &centred).unwrap();
    let (l0, r0) = (left(&l), right(&l));
    assert!(((l0 + r0) / 2.0 - 500.0).abs() < 4.0, "{l0} {r0}");
}

/// H1 (text): accented text in every font and fit, as the renderer will draw it.
#[test]
fn golden_text() {
    const W: u32 = 1280;
    const H: u32 = 480;
    let fonts = Fonts::builtin();
    let mut atlas = Atlas::new();
    let mut image = vec![0u8; (W * H * 4) as usize];
    for texel in image.as_chunks_mut::<4>().0 {
        *texel = [24, 26, 32, 255];
    }
    let rows: [(&str, &str, f32, Fit, bool); 6] = [
        (
            "Barlow",
            "Ça va, Élodie ? Zoë Ñúñez — façade, cœur",
            44.0,
            Fit::default(),
            false,
        ),
        (
            "Barlow SemiBold",
            "Hôtel de Ville · 12:34.5",
            44.0,
            Fit::default(),
            false,
        ),
        (
            "Barlow Bold",
            "Kévin Moreau N°10",
            44.0,
            Fit::default(),
            true,
        ),
        (
            "Barlow Condensed SemiBold",
            "Équipe à domicile 28 – 27 Visiteurs",
            44.0,
            Fit::default(),
            false,
        ),
        (
            "Barlow Condensed Bold",
            "Maximilien-Alexandre de La Rochefoucauld",
            56.0,
            Fit::default(),
            true,
        ),
        (
            "Ubuntu Light",
            "Lieu : Palais des Sports, Besançon",
            40.0,
            Fit::Clip,
            false,
        ),
    ];
    for (n, (font, text, size, fit, upper)) in rows.into_iter().enumerate() {
        let style = TextStyle {
            fit,
            uppercase: upper,
            ..TextStyle::new(fonts.find(font).unwrap(), size)
        };
        let row = area(40.0, 20.0 + n as f32 * 75.0, 900.0, 70.0);
        let l = layout(&fonts, &mut atlas, text, row, &style).unwrap();
        paint(&atlas, &l.quads, &mut image, W, [235, 235, 235]);
    }
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/titles_text.png");
    if std::env::var_os("VMA_UPDATE_GOLDEN").is_some() {
        image::save_buffer(&path, &image, W, H, image::ColorType::Rgba8).unwrap();
        eprintln!("golden updated: {}", path.display());
        return;
    }
    let reference = image::open(&path)
        .unwrap_or_else(|e| panic!("missing golden {} ({e}); see module docs", path.display()))
        .to_rgba8();
    assert_eq!(reference.dimensions(), (W, H));
    let mse = image
        .iter()
        .zip(reference.as_raw())
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum::<f64>()
        / image.len() as f64;
    let psnr = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0f64.powi(2) / mse).log10()
    };
    if psnr < 50.0 {
        let actual = path.with_extension("actual.png");
        image::save_buffer(&actual, &image, W, H, image::ColorType::Rgba8).unwrap();
        panic!(
            "PSNR {psnr:.2} dB < 50 dB; actual written to {}",
            actual.display()
        );
    }
}
