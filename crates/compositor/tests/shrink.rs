//! Shrink (Phase 7C, ADR 0020 § 5): the Program as a 320 × 180 thumbnail, box filter in
//! linear light. Needs a GPU adapter (software is enough).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use vma_compositor::thumbnails::{THUMBNAIL_HEIGHT, THUMBNAIL_WIDTH, thumbnail_resolution};
use vma_compositor::{PROGRAM_FORMAT, RenderTarget, Shrink, headless, readback};

/// A 1920 × 1080 picture: left half a texel checkerboard of black and white, right half a
/// flat grey of 100, except a white square of 6 × 6 texels at (1800, 900).
fn source(gpu: &headless::HeadlessGpu) -> wgpu::Texture {
    let (w, h) = (1920u32, 1080u32);
    let mut texels = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v = if x < w / 2 {
                if (x + y) % 2 == 0 { 255 } else { 0 }
            } else if (1800..1806).contains(&x) && (900..906).contains(&y) {
                255
            } else {
                100
            };
            let i = ((y * w + x) * 4) as usize;
            texels[i..i + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shrink.source"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PROGRAM_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: None,
        },
        texture.size(),
    );
    texture
}

#[test]
fn the_program_thumbnail_averages_in_linear_light() {
    let gpu = pollster::block_on(headless::request_gpu()).expect("GPU adapter required");
    let shrink = Shrink::new(&gpu.device, THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT);
    let texture = source(&gpu);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bound = shrink.bind(&gpu.device, &view);
    let target = RenderTarget::new(&gpu.device, thumbnail_resolution(), "thumb");
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    shrink.encode(&mut encoder, &bound, &target);
    gpu.queue.submit([encoder.finish()]);
    let pixels = readback::read_rgba8(&gpu.device, &gpu.queue, &target).unwrap();
    let at = |x: u32, y: u32| {
        let i = ((y * THUMBNAIL_WIDTH + x) * 4) as usize;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    // Half the texels white: half the light, 0.5^(1/2.4) = 0.749 → 191 (a gamma average
    // would give 128).
    for (x, y) in [(0, 0), (80, 90), (159, 179)] {
        let [r, g, b, a] = at(x, y);
        assert!((190..=192).contains(&r), "({x}, {y}): {r}");
        assert_eq!((r, g, a), (b, b, 255));
    }
    // A flat area keeps its value.
    for (x, y) in [(160, 0), (250, 100), (319, 179)] {
        assert!(
            (99..=101).contains(&at(x, y)[0]),
            "({x}, {y}): {:?}",
            at(x, y)
        );
    }
    // The 6 × 6 square is exactly one thumbnail pixel: nothing lost, nothing spread.
    assert_eq!(at(300, 150)[0], 255);
    for (x, y) in [(299, 150), (301, 150), (300, 149), (300, 151)] {
        assert!(
            (99..=101).contains(&at(x, y)[0]),
            "({x}, {y}): {:?}",
            at(x, y)
        );
    }
}
