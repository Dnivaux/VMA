//! The automates' pictures (Phase 7C, ADR 0020 § 5), with the real render thread and a GPU (a
//! software adapter is enough): nothing is read back while nobody wants them; then the Program
//! and every input, at the pace asked, in their colours; again nothing once stopped.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::{Duration, Instant};

use vma_compositor::headless;
use vma_core::{FrameRate, InputId, Resolution, Rgb8};
use vma_engine::{
    CELL_BYTES, Command, EngineConfig, InputSpec, Journal, RenderEngine, Source, StateReader,
};

fn wait(state: &StateReader, test: impl Fn(&vma_engine::State) -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !test(&state.load()) {
        assert!(Instant::now() < end, "state never got there");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Mean R, G, B of a thumbnail.
fn mean(pixels: &[u8]) -> [u32; 3] {
    let n = (pixels.len() / 4) as u32;
    let mut sum = [0u32; 3];
    for px in pixels.as_chunks::<4>().0 {
        for c in 0..3 {
            sum[c] += u32::from(px[c]);
        }
    }
    sum.map(|s| s / n)
}

#[test]
fn the_program_and_the_inputs_are_read_back_at_the_pace_asked() {
    let gpu = pollster::block_on(headless::request_gpu()).expect("GPU adapter required");
    let (engine, _readers) = RenderEngine::spawn(
        gpu.device.clone(),
        gpu.queue,
        EngineConfig {
            rate: FrameRate::FPS_50,
            resolution: Resolution::new(640, 360).unwrap(),
            ..EngineConfig::default()
        },
        Journal::Disabled,
    )
    .unwrap();
    let colors = [Rgb8::new(200, 30, 30), Rgb8::new(30, 200, 30)];
    for color in colors {
        engine
            .commands()
            .send(
                Source::Script,
                Command::AddInput {
                    spec: InputSpec::Color { color },
                    name: None,
                },
            )
            .unwrap();
    }
    let state = engine.state();
    wait(&state, |s| s.inputs.len() == 2 && s.program.is_some());
    let ids: Vec<InputId> = state.load().inputs.iter().map(|i| i.id).collect();
    let frames = engine.plugin_frames();

    std::thread::sleep(Duration::from_millis(300));
    assert!(frames.next(Duration::ZERO).is_none(), "nobody asked");
    assert_eq!(frames.counts(), (0, 0));

    frames.set_fps(50);
    assert_eq!(frames.fps(), 10, "10 a second at most");
    let start = Instant::now();
    let mut indices = Vec::new();
    for _ in 0..10 {
        let frame = frames.next(Duration::from_secs(5)).expect("a reading");
        let mut cells = Vec::new();
        let index = frames
            .read(frame, |input, pixels| {
                assert_eq!(pixels.len(), CELL_BYTES);
                cells.push((input, mean(pixels)));
            })
            .unwrap();
        indices.push(index);
        assert_eq!(cells.len(), 3, "Program and two inputs: {cells:?}");
        // The Program shows input 1 (red), each cell its input.
        assert_eq!(cells[0].0, None);
        for (cell, color) in [(&cells[0], colors[0]), (&cells[1], colors[0])] {
            let [r, g, b] = cell.1;
            assert!(
                r.abs_diff(u32::from(color.r)) <= 2
                    && g.abs_diff(u32::from(color.g)) <= 2
                    && b.abs_diff(u32::from(color.b)) <= 2,
                "{cells:?}"
            );
        }
        assert_eq!((cells[1].0, cells[2].0), (Some(ids[0]), Some(ids[1])));
        assert!(cells[2].1[1] > 190, "{cells:?}");
    }
    let took = start.elapsed();
    // Every 5th tick at 50p: 10 a second (the first one comes at once).
    for pair in indices.windows(2) {
        assert_eq!(pair[1] - pair[0], 5, "{indices:?}");
    }
    assert!(took >= Duration::from_millis(800), "{took:?}");

    frames.set_fps(0);
    // Readings already in the buffers may still come; then none.
    while frames
        .next(Duration::from_millis(300))
        .map(|f| frames.read(f, |_, _| {}))
        .is_some()
    {}
    assert!(frames.next(Duration::from_millis(500)).is_none(), "stopped");
    let (read, dropped) = frames.counts();
    assert!(read >= 10, "{read}");
    assert_eq!(dropped, 0, "the reader kept up");
}
