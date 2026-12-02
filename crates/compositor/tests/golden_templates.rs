//! The general templates VMA comes with (Phase 8A step 5; H1): each one, laid out by
//! `vma-titles` with the values an operator would type, drawn in 1080p over a known Program
//! and compared to its reference picture. The ticker is drawn part way through its scroll,
//! the clock at 4:37.
//!
//! Golden pictures `tests/golden/template_<name>.png`; after an intentional visual change:
//! `VMA_UPDATE_GOLDEN=1 cargo nextest run -p vma-compositor --test golden_templates`, then
//! look at them. Needs a GPU adapter (software is enough).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use vma_compositor::{
    Key, Keys, Mix, Mixer, RenderTarget, Source, TitleFrame, TitleLayer, TitleRenderer, headless,
    readback,
};
use vma_core::{Resolution, Rgb8};
use vma_titles::{Atlas, Atlases, Fonts, ImageAtlas, NoData, Template, Values, build, builtin};

const W: u32 = 1920;
const H: u32 = 1080;
const MIN_PSNR_DB: f64 = 40.0;
const BACKGROUND: Rgb8 = Rgb8::new(60, 90, 70);

struct Rig {
    gpu: headless::HeadlessGpu,
    program: Mixer,
    out: RenderTarget,
    renderer: TitleRenderer,
    fonts: Fonts,
}

impl Rig {
    fn new() -> Self {
        let gpu = pollster::block_on(headless::request_gpu()).expect("GPU adapter required");
        eprintln!(
            "adapter: {} ({:?})",
            gpu.adapter_info.name, gpu.adapter_info.backend
        );
        let resolution = Resolution::new(W, H).unwrap();
        Self {
            program: Mixer::with_keys(&gpu.device, resolution),
            out: RenderTarget::new(&gpu.device, resolution, "out"),
            renderer: TitleRenderer::new(&gpu.device),
            fonts: Fonts::builtin(),
            gpu,
        }
    }

    /// Template `name` with `values`, its ticker `ticker_ns` into its scroll, clock 0 at
    /// `clock_ms`, as the Program shows it.
    fn render(
        &self,
        name: &str,
        values: &[(&str, &str)],
        ticker_ns: u64,
        clock_ms: u32,
    ) -> Vec<u8> {
        let template = Template::parse(builtin(name).unwrap()).unwrap();
        let values = Values(
            values
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        );
        let (mut glyphs, mut images) = (Atlas::new(), ImageAtlas::new());
        let built = build(
            &template,
            &values,
            &NoData,
            &self.fonts,
            Atlases {
                glyphs: &mut glyphs,
                images: &mut images,
            },
            W,
            H,
        )
        .unwrap();
        assert!(built.problems.is_empty(), "{name}: {:?}", built.problems);
        let q = &self.gpu.queue;
        if let Some(d) = glyphs.take_dirty() {
            self.renderer
                .upload_glyphs(q, glyphs.pixels(), [d.x, d.y, d.w, d.h]);
        }
        if let Some(d) = images.take_dirty() {
            self.renderer
                .upload_images(q, images.pixels(), [d.x, d.y, d.w, d.h]);
        }
        let layer = TitleLayer::new(
            &self.gpu.device,
            &self.renderer,
            Resolution::new(W, H).unwrap(),
        );
        layer.set_instances(q, &built.quads);
        // As the render thread does (`TitleSlot::frame`), shown whole.
        let mut frame = TitleFrame::default();
        for (k, set) in built.digit_sets.iter().enumerate() {
            for d in 0..12 {
                frame.digit_uv[k * 12 + d] = set.uv[d];
                frame.digit_bearing[k * 12 + d] = set.bearing[d];
            }
        }
        frame.set_clock(0, clock_ms);
        for (n, t) in built.tickers.iter().enumerate() {
            frame.set_ticker(n, t.area, t.shift(ticker_ns));
        }
        layer.set_frame(q, &frame);
        let mut keys = Keys::default();
        keys.overlays[0] = Some(Key {
            source: Source::Title(&layer),
            opacity: 1.0,
        });
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.program.encode_keyed(
            q,
            &mut encoder,
            &Mix::single(Source::Color(BACKGROUND)),
            &keys,
            self.out.view(),
        );
        q.submit([encoder.finish()]);
        readback::read_rgba8(&self.gpu.device, q, &self.out).unwrap()
    }
}

fn px(img: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [img[i], img[i + 1], img[i + 2]]
}

const BG: [u8; 3] = [BACKGROUND.r, BACKGROUND.g, BACKGROUND.b];

fn check_golden(name: &str, img: &[u8]) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden")
        .join(format!("template_{name}.png"));
    if std::env::var_os("VMA_UPDATE_GOLDEN").is_some() {
        image::save_buffer(&path, img, W, H, image::ColorType::Rgba8).unwrap();
        eprintln!("golden updated: {}", path.display());
        return;
    }
    let reference = image::open(&path)
        .unwrap_or_else(|e| panic!("missing golden {} ({e}); see module docs", path.display()))
        .to_rgba8();
    assert_eq!(reference.dimensions(), (W, H));
    let mse = img
        .iter()
        .zip(reference.as_raw())
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum::<f64>()
        / img.len() as f64;
    let psnr = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0f64.powi(2) / mse).log10()
    };
    if psnr < MIN_PSNR_DB {
        let actual = path.with_extension("actual.png");
        image::save_buffer(&actual, img, W, H, image::ColorType::Rgba8).unwrap();
        panic!(
            "{name}: PSNR {psnr:.2} dB < {MIN_PSNR_DB}; actual written to {}",
            actual.display()
        );
    }
    eprintln!("{name}: PSNR {psnr:.2} dB");
}

/// A logo with transparency: a disc in a gradient, 300 × 200 (it fits the box by its width).
fn logo_file() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vma-templates-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("logo.png");
    let picture = image::RgbaImage::from_fn(300, 200, |x, y| {
        let (dx, dy) = (x as f32 - 149.5, (y as f32 - 99.5) * 1.5);
        let inside = ((148.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0) * 255.0) as u8;
        image::Rgba([230, (y + 40) as u8, (x / 2) as u8, inside])
    });
    picture.save(&path).unwrap();
    path
}

#[test]
fn the_general_templates_match_their_pictures() {
    let rig = Rig::new();
    let logo = logo_file();
    let logo = logo.to_string_lossy().replace('\\', "/");
    let ticker_text = "Prochain match samedi à 20 h 30\nBilletterie ouverte à l'accueil\n\
                       École de hand : inscriptions dès septembre";
    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, u64);
    let cases: [Case; 6] = [
        (
            "bandeau",
            vec![
                ("Nom", "Kévin Moreau"),
                ("Fonction", "Entraîneur · Besançon"),
            ],
            0,
        ),
        (
            "titre",
            vec![
                ("Titre", "Finale régionale"),
                ("SousTitre", "Salle Jean-Zay · Coup d'envoi à 20 h 30"),
            ],
            0,
        ),
        ("chrono", vec![("Titre", "Reprise dans")], 0),
        ("defilant", vec![("Texte", ticker_text)], 10_000_000_000),
        (
            "lieu-date",
            vec![
                ("Lieu", "Palais des sports · Besançon"),
                ("Date", "Samedi 5 décembre 2026"),
            ],
            0,
        ),
        ("logo", vec![("Logo", logo.as_str())], 0),
    ];
    for (name, values, ticker_ns) in cases {
        let img = rig.render(name, &values, ticker_ns, 277_000);
        // Away from every template: the Program exactly (the title is transparent there).
        assert_eq!(px(&img, 960, 540), BG, "{name}");
        check_golden(name, &img);
    }
}

/// The ticker's glyphs only show inside its box (left of it: the label; right of the
/// screen: nothing), and they move with the shift.
#[test]
fn a_ticker_scrolls_inside_its_box() {
    let rig = Rig::new();
    // Longer than the 750 px shown at five seconds.
    let long = "I".repeat(150);
    let text = [("Texte", long.as_str())];
    // Before it starts: nothing of the text in the box yet, only the band.
    let start = rig.render("defilant", &text, 0, 0);
    let band = px(&start, 1000, 1020);
    for x in (300..1900).step_by(10) {
        assert_eq!(px(&start, x, 1020), band, "x {x}: no glyph yet");
    }
    // Five seconds in: 750 px of text, from the box's right edge.
    let later = rig.render("defilant", &text, 5_000_000_000, 0);
    let lit = (256..1920)
        .filter(|x| px(&later, *x, 1020) != band)
        .collect::<Vec<_>>();
    assert!(!lit.is_empty());
    let (first, last) = (lit[0], *lit.last().unwrap());
    assert!((1920 - 760..=1920 - 740).contains(&first), "{first}");
    assert!(last >= 1900, "{last}");
    // The label's box (left of the ticker) is never drawn over by it: a ticker far into its
    // scroll leaves the label as it was.
    let far = rig.render("defilant", &text, 60_000_000_000, 0);
    for x in (0..240).step_by(4) {
        for y in [995, 1045] {
            assert_eq!(px(&far, x, y), px(&start, x, y), "label at {x}, {y}");
        }
    }
}

/// A title's thumbnail: drawn over black in its cell of the atlas, scaled to it.
#[test]
fn a_title_has_a_thumbnail() {
    use vma_compositor::thumbnails::{self, ThumbnailPainter};
    let rig = Rig::new();
    let template = Template::parse(builtin("bandeau").unwrap()).unwrap();
    let (mut glyphs, mut images) = (Atlas::new(), ImageAtlas::new());
    let built = build(
        &template,
        &Values::default(),
        &NoData,
        &rig.fonts,
        Atlases {
            glyphs: &mut glyphs,
            images: &mut images,
        },
        W,
        H,
    )
    .unwrap();
    let q = &rig.gpu.queue;
    if let Some(d) = glyphs.take_dirty() {
        rig.renderer
            .upload_glyphs(q, glyphs.pixels(), [d.x, d.y, d.w, d.h]);
    }
    let layer = TitleLayer::new(
        &rig.gpu.device,
        &rig.renderer,
        Resolution::new(W, H).unwrap(),
    );
    layer.set_instances(q, &built.quads);
    layer.set_frame(q, &TitleFrame::default());
    let painter = ThumbnailPainter::new(&rig.gpu.device);
    let atlas = thumbnails::new_atlas(&rig.gpu.device, "atlas");
    let mut encoder = rig.gpu.device.create_command_encoder(&Default::default());
    painter.encode(
        q,
        &mut encoder,
        atlas.view(),
        0,
        [(3, Source::Title(&layer))].into_iter(),
    );
    q.submit([encoder.finish()]);
    let img = readback::read_rgba8(&rig.gpu.device, q, &atlas).unwrap();
    let aw = atlas.resolution().width();
    let (cx, cy, _, _) = thumbnails::cell_rect(3).unwrap();
    let at = |x: u32, y: u32| {
        let i = (((cy + y) * aw + cx + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2]]
    };
    // The red bar (canvas 96–916 × 846–950) at a sixth: x 16–152, y 141–158.
    assert_eq!(at(140, 145), [0xC8, 0x1E, 0x2D], "the bar");
    assert_eq!(at(300, 20), [0, 0, 0], "black around it");
}
