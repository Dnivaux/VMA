//! The templates VMA comes with (Phase 8A step 5, 8B step 3; H1): each one, laid out by
//! `vma-titles` with the values an operator would type (the sport ones: a match under way),
//! drawn in 1080p over a known Program and compared to its reference picture. The ticker is
//! drawn part way through its scroll, the clock at 4:37.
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
use vma_titles::{
    Atlas, Atlases, Data, Fonts, ImageAtlas, NoData, Template, Values, build, builtin,
};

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
        self.render_with(name, values, &NoData, &[(0, clock_ms)], ticker_ns)
    }

    /// Template `name` with `values` and the show's `data`, its clocks (slot, ms) set, its
    /// elements without value left out (as `vma-title-layout` does).
    fn render_with(
        &self,
        name: &str,
        values: &[(&str, &str)],
        data: &dyn Data,
        clocks: &[(usize, u32)],
        ticker_ns: u64,
    ) -> Vec<u8> {
        let template = Template::parse(builtin(name).unwrap()).unwrap();
        let values = Values(
            values
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        );
        let template = template.shown(&|v| values.fill(&template, v, data));
        let (mut glyphs, mut images) = (Atlas::new(), ImageAtlas::new());
        let built = build(
            &template,
            &values,
            data,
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
        for (slot, ms) in clocks {
            frame.set_clock(*slot, *ms);
        }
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

/// A match under way: Besançon 17 – 15 Metz in the second half, a suspension each, a time-out
/// of Metz; the roster of Besançon; the title about its goalkeeper (and a substitution).
struct Show {
    data: std::collections::HashMap<String, String>,
}

impl Data for Show {
    fn get(&self, name: &str) -> Option<String> {
        self.data.get(name).cloned()
    }
}

fn show(logo: &str, photo: &str) -> Show {
    let mut d = std::collections::HashMap::new();
    let mut put = |k: &str, v: &str| {
        d.insert(k.to_owned(), v.to_owned());
    };
    for (side, name, short, colour, score, scorers) in [
        (
            "home",
            "Besançon",
            "BES",
            "#1E5AA8",
            "17",
            "Faure (5) · Martin (4) · Roux (3)",
        ),
        (
            "away",
            "Metz Handball",
            "MET",
            "#C8102E",
            "15",
            "Lambert (6) · n° 9 (2)",
        ),
    ] {
        put(&format!("{side}.name"), name);
        put(&format!("{side}.short"), short);
        put(&format!("{side}.colour"), colour);
        put(&format!("{side}.colour2"), "#FFFFFF");
        put(&format!("{side}.logo"), logo);
        put(&format!("{side}.score"), score);
        put(&format!("{side}.scorers"), scorers);
        put(&format!("{side}.suspension2.number"), "");
    }
    put("home.suspension1.number", "7");
    put("away.suspension1.number", "12");
    let roster = [
        (1, "Lucie Bernard"),
        (7, "Élodie Faure"),
        (10, "Zoë Martin"),
        (11, "Léa Roux"),
        (13, "Inès Garnier"),
        (14, "Chloé Lefèvre"),
        (16, "Manon Girard"),
        (18, "Jade Bonnet"),
        (20, "Camille Dupuis"),
        (21, "Sarah Morel"),
        (22, "Emma Fournier"),
        (23, "Louise Mercier"),
        (24, "Anaïs Blanc"),
        (25, "Clara Guérin"),
    ];
    for (n, (number, name)) in roster.iter().enumerate() {
        put(&format!("team.player{}.number", n + 1), &number.to_string());
        put(&format!("team.player{}.name", n + 1), name);
    }
    for k in ["name", "short", "colour", "colour2", "logo"] {
        let v = d.get(&format!("home.{k}")).cloned().unwrap();
        d.insert(format!("team.{k}"), v);
    }
    let mut put = |k: &str, v: &str| {
        d.insert(k.to_owned(), v.to_owned());
    };
    put("team.coach", "Kévin Moreau");
    put("player.number", "7");
    put("player.name", "Élodie Faure");
    put("player.position", "Gardienne");
    put("player.photo", photo);
    put("player2.number", "10");
    put("player2.name", "Zoë Martin");
    put("match.period", "2e mi-temps");
    put("match.period_short", "MT2");
    put("match.competition", "Nationale 1 féminine · 12e journée");
    put("match.venue", "Palais des sports · Besançon");
    put("match.date", "Samedi 12 décembre 2026");
    put("match.time", "20 h 30");
    put(
        "match.officials",
        "Jean Dupont · Marie Leroy\nDélégué : Paul Martin",
    );
    put("match.timeout", "1");
    put("match.timeout_team", "Metz Handball");
    put("match.timeout_short", "MET");
    put("match.timeout_colour", "#C8102E");
    put("match.timeout_logo", logo);
    Show { data: d }
}

/// A player's photo: a face-like oval on a flat background, 300 × 400.
fn photo_file() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vma-templates-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("photo.jpg");
    let picture = image::RgbImage::from_fn(300, 400, |x, y| {
        let (dx, dy) = ((x as f32 - 150.0) / 90.0, (y as f32 - 170.0) / 120.0);
        if dx * dx + dy * dy < 1.0 {
            image::Rgb([220, 180, 150])
        } else {
            image::Rgb([40, 60, (y / 3) as u8])
        }
    });
    picture.save(&path).unwrap();
    path
}

#[test]
fn the_sport_templates_match_their_pictures() {
    let rig = Rig::new();
    let logo = logo_file().to_string_lossy().replace('\\', "/");
    let photo = photo_file().to_string_lossy().replace('\\', "/");
    let show = show(&logo, &photo);
    // Match clock 41:27 (slot 32), time-out 0:38 (33), suspensions 1:23 (34) and 0:12 (40),
    // the title's player's suspension 1:23 (46).
    let clocks = [
        (32, 2_487_000),
        (33, 38_000),
        (34, 83_000),
        (40, 12_000),
        (46, 83_000),
    ];
    let stats = [
        ("Stat1Dom", "31"),
        ("Stat1Vis", "28"),
        ("Stat2Dom", "12"),
        ("Stat2Vis", "9"),
        ("Stat3Dom", "7"),
        ("Stat3Vis", "11"),
        ("Stat4Dom", "2"),
        ("Stat4Vis", "3"),
    ];
    let cases: [(&str, &[(&str, &str)]); 12] = [
        ("score", &[]),
        ("score-large", &[]),
        ("presentation", &[]),
        ("composition", &[]),
        ("joueur", &[]),
        ("but", &[]),
        ("exclusion", &[]),
        ("temps-mort", &[]),
        ("mi-temps", &[("Titre", "Score final")]),
        ("arbitres", &[]),
        ("changement", &[]),
        ("statistique", &stats),
    ];
    for (name, values) in cases {
        let img = rig.render_with(name, values, &show, &clocks, 0);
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
