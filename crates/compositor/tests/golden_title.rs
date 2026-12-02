//! Native titles on the GPU (Phase 8A step 3, ADR 0021 § 4; H1, H3 on the compositor side): a
//! title of every kind of quad (rounded rectangle with gradient and outline, text laid out by
//! `vma-titles`, image, clock digits chosen by the shader) keyed as overlay 1 over a known
//! Program, shown whole and mid-animation (wipe, fade, slide).
//!
//! Golden pictures `tests/golden/title_shown.png`, `title_animated.png`; after an intentional
//! visual change: `VMA_UPDATE_GOLDEN=1 cargo nextest run -p vma-compositor --test golden_title`,
//! then look at them. Needs a GPU adapter (software is enough).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stdout
)]

use std::path::PathBuf;

use vma_compositor::title::{DigitRole, GroupUniform, WipeFrom};
use vma_compositor::{
    Key, Keys, Mix, Mixer, RenderTarget, Source, TitleFrame, TitleInstance, TitleLayer,
    TitleRenderer, headless, readback,
};
use vma_core::{Resolution, Rgb8};
use vma_titles::{Atlas, BoxPx, Fonts, TextStyle, layout};

const W: u32 = 1280;
const H: u32 = 720;
const MIN_PSNR_DB: f64 = 40.0;
const BACKGROUND: Rgb8 = Rgb8::new(40, 60, 90);

struct Rig {
    gpu: headless::HeadlessGpu,
    program: Mixer,
    out: RenderTarget,
    renderer: TitleRenderer,
    layer: TitleLayer,
}

/// R'G'B' 0–255 and alpha 0–1 as an instance colour.
fn rgba(r: u8, g: u8, b: u8, a: f32) -> [f32; 4] {
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        a,
    ]
}

/// Glyph quads of `text` as instances of `group`.
#[allow(clippy::too_many_arguments)]
fn text(
    fonts: &Fonts,
    atlas: &mut Atlas,
    out: &mut Vec<TitleInstance>,
    text: &str,
    area: BoxPx,
    style: &TextStyle,
    colour: [f32; 4],
    group: u32,
) {
    let l = layout(fonts, atlas, text, area, style).unwrap();
    for q in l.quads {
        let r = q.region;
        out.push(TitleInstance::glyph(
            [q.x, q.y, f32::from(r.w), f32::from(r.h)],
            [
                f32::from(r.x),
                f32::from(r.y),
                f32::from(r.w),
                f32::from(r.h),
            ],
            colour,
            group,
        ));
    }
}

impl Rig {
    fn new() -> Self {
        let gpu = pollster::block_on(headless::request_gpu()).expect("GPU adapter required");
        eprintln!(
            "adapter: {} ({:?})",
            gpu.adapter_info.name, gpu.adapter_info.backend
        );
        let resolution = Resolution::new(W, H).unwrap();
        let renderer = TitleRenderer::new(&gpu.device);
        let layer = TitleLayer::new(&gpu.device, &renderer, resolution);
        Self {
            program: Mixer::with_keys(&gpu.device, resolution),
            out: RenderTarget::new(&gpu.device, resolution, "out"),
            renderer,
            layer,
            gpu,
        }
    }

    /// A lower third: a bar (group 0) wiped in, a name and a clock (group 1) faded in, a logo
    /// (group 1); returns the frame showing it whole, the clock at `clock_ms`.
    fn build(&mut self, clock_ms: u32) -> TitleFrame {
        let fonts = Fonts::builtin();
        let mut atlas = Atlas::new();
        let mut quads = Vec::new();
        // The bar: rounded, gradient downwards, a light outline.
        let mut bar =
            TitleInstance::rect([80.0, 540.0, 900.0, 110.0], rgba(200, 30, 45, 1.0), 14.0, 0);
        bar.colour2 = rgba(120, 10, 25, 1.0);
        bar.params[1] = 3.0;
        bar.params[2] = 1.0;
        bar.uv = rgba(255, 255, 255, 0.9);
        quads.push(bar);
        // A half-transparent band under it.
        quads.push(TitleInstance::rect(
            [80.0, 655.0, 600.0, 40.0],
            rgba(0, 0, 0, 0.5),
            0.0,
            0,
        ));
        let name = TextStyle {
            uppercase: true,
            ..TextStyle::new(fonts.find("Barlow Condensed Bold").unwrap(), 64.0)
        };
        text(
            &fonts,
            &mut atlas,
            &mut quads,
            "Élodie Faure-Hénin",
            BoxPx {
                x: 110.0,
                y: 545.0,
                w: 560.0,
                h: 100.0,
            },
            &name,
            rgba(255, 255, 255, 1.0),
            1,
        );
        let small = TextStyle::new(fonts.find("Barlow SemiBold").unwrap(), 26.0);
        text(
            &fonts,
            &mut atlas,
            &mut quads,
            "Gardienne · Besançon",
            BoxPx {
                x: 100.0,
                y: 655.0,
                w: 560.0,
                h: 40.0,
            },
            &small,
            rgba(235, 235, 235, 1.0),
            1,
        );
        // The clock's digits: their glyphs from one layout of « 0123456789:. ».
        let digits = TextStyle::new(fonts.find("Barlow Bold").unwrap(), 56.0);
        let set = layout(
            &fonts,
            &mut atlas,
            "0123456789:.",
            BoxPx {
                x: 0.0,
                y: 0.0,
                w: 2000.0,
                h: 100.0,
            },
            &digits,
        )
        .unwrap();
        let mut frame = TitleFrame::default();
        for (k, q) in set.quads.iter().enumerate() {
            let r = q.region;
            frame.digit_uv[k] = [
                f32::from(r.x),
                f32::from(r.y),
                f32::from(r.w),
                f32::from(r.h),
            ];
            frame.digit_bearing[k] = [f32::from(r.left), f32::from(r.top), 0.0, 0.0];
        }
        let white = rgba(255, 255, 255, 1.0);
        let cell = 34.0;
        let (x0, baseline) = (690.0, 615.0);
        let roles = [
            (DigitRole::TotalMinutesTens, true),
            (DigitRole::TotalMinutesUnits, false),
        ];
        for (i, (role, blank)) in roles.into_iter().enumerate() {
            quads.push(TitleInstance::clock_digit(
                x0 + i as f32 * cell,
                baseline,
                cell,
                0,
                0,
                role,
                blank,
                white,
                1,
            ));
        }
        let colon = set.quads[10].region;
        quads.push(TitleInstance::glyph(
            [
                x0 + 2.0 * cell + 4.0,
                baseline - f32::from(colon.top),
                f32::from(colon.w),
                f32::from(colon.h),
            ],
            [
                f32::from(colon.x),
                f32::from(colon.y),
                f32::from(colon.w),
                f32::from(colon.h),
            ],
            white,
            1,
        ));
        for (i, role) in [DigitRole::SecondTens, DigitRole::SecondUnits]
            .into_iter()
            .enumerate()
        {
            quads.push(TitleInstance::clock_digit(
                x0 + 2.0 * cell + 16.0 + i as f32 * cell,
                baseline,
                cell,
                0,
                0,
                role,
                false,
                white,
                1,
            ));
        }
        frame.set_clock(0, clock_ms);
        // A logo: a disc in a gradient, drawn into the image atlas.
        let side = vma_compositor::title::TITLE_ATLAS_SIZE as usize;
        let mut images = vec![0u8; side * side * 4];
        let logo = 96usize;
        for y in 0..logo {
            for x in 0..logo {
                let (dx, dy) = (x as f32 - 47.5, y as f32 - 47.5);
                let inside = ((46.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0) * 255.0) as u8;
                let at = (y * side + x) * 4;
                images[at..at + 4].copy_from_slice(&[255, (x * 2) as u8, 40, inside]);
            }
        }
        quads.push(TitleInstance::image(
            [870.0, 547.0, 96.0, 96.0],
            [0.0, 0.0, 96.0, 96.0],
            1.0,
            1,
        ));
        let q = &self.gpu.queue;
        let dirty = atlas.take_dirty().unwrap();
        self.renderer
            .upload_glyphs(q, atlas.pixels(), [dirty.x, dirty.y, dirty.w, dirty.h]);
        self.renderer.upload_images(q, &images, [0, 0, 96, 96]);
        self.layer.set_instances(q, &quads);
        frame
    }

    fn render(&self, frame: &TitleFrame) -> Vec<u8> {
        self.layer.set_frame(&self.gpu.queue, frame);
        let mut keys = Keys::default();
        keys.overlays[0] = Some(Key {
            source: Source::Title(&self.layer),
            opacity: 1.0,
        });
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.program.encode_keyed(
            &self.gpu.queue,
            &mut encoder,
            &Mix::single(Source::Color(BACKGROUND)),
            &keys,
            self.out.view(),
        );
        self.gpu.queue.submit([encoder.finish()]);
        readback::read_rgba8(&self.gpu.device, &self.gpu.queue, &self.out).unwrap()
    }
}

fn px(img: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [img[i], img[i + 1], img[i + 2]]
}

fn check_golden(name: &str, img: &[u8]) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden")
        .join(name);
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

/// H1 (compositor): the title shown whole; transparent around it, the half-transparent band
/// over the background, the clock at 12:34.
#[test]
fn a_title_is_drawn_over_the_program() {
    let mut rig = Rig::new();
    let frame = rig.build(754_300);
    let img = rig.render(&frame);
    // Nothing of the title here: the background exactly.
    assert_eq!(px(&img, 20, 20), [BACKGROUND.r, BACKGROUND.g, BACKGROUND.b]);
    // The black band at alpha 0.5 over the background: half of it, within a code.
    let band = px(&img, 670, 690);
    for (got, bg) in band.iter().zip([BACKGROUND.r, BACKGROUND.g, BACKGROUND.b]) {
        let want = f64::from(bg) * 0.5;
        assert!((f64::from(*got) - want).abs() <= 1.0, "band {band:?}");
    }
    check_golden("title_shown.png", &img);
}

/// H3 (compositor): mid-animation, the bar half wiped in from the left (its right half not
/// drawn yet), the text half faded and 40 px to the left; the clock at 0:05 drops its leading
/// zero.
#[test]
fn a_title_animates_by_its_groups() {
    let mut rig = Rig::new();
    let mut frame = rig.build(5_000);
    frame.set_wipe(0, 0.5, WipeFrom::Left, [80.0, 540.0, 900.0, 155.0]);
    frame.set_group(1, 0.5, [-40.0, 0.0]);
    let img = rig.render(&frame);
    // Right of the wipe's edge (80 + 450): the background, the bar not there yet.
    assert_eq!(
        px(&img, 700, 560),
        [BACKGROUND.r, BACKGROUND.g, BACKGROUND.b]
    );
    // Left of it: the bar.
    assert_ne!(
        px(&img, 300, 560),
        [BACKGROUND.r, BACKGROUND.g, BACKGROUND.b]
    );
    check_golden("title_animated.png", &img);
    // The same frame shown whole again: back to the first picture's groups.
    frame.groups = [GroupUniform::SHOWN; vma_compositor::title::TITLE_GROUPS];
    let whole = rig.render(&frame);
    assert_ne!(
        px(&whole, 700, 560),
        [BACKGROUND.r, BACKGROUND.g, BACKGROUND.b]
    );
}
