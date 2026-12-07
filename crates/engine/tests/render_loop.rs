//! Render-loop tests on a real GPU (a software adapter is enough).
//!
//! - `runs_one_second`: CI smoke test.
//! - `triple_buffer_gpu_stress`: the UI-side triple-buffer invariant holds on the GPU.
//! - `device_lost_stops_rendering_not_the_clock`: behaviour on GPU device loss.
//! - `window_gpu_errors_are_counted_apart`: errors of the main thread (the window) are not
//!   the Program's.
//! - `commands_reach_the_render_thread_and_the_journal`: command → control → plan → render
//!   with the real threads, journal written and replayable.
//! - `program_pixels_follow_cut_and_fade`: solid colours on air, Cut, Fade, read back from the
//!   Program frames the UI would show.
//! - `feed_pictures_reach_program_preview_and_thumbnails`: pictures pushed into an input's
//!   feed, read back from every output.
//! - `hot_add_and_remove_without_missed_frames`: A12, 20 fed inputs added and removed while
//!   rendering.
//! - `fade_to_black_darkens_the_outputs_not_the_program_view`: B11 with the real threads.
//!
//! The other tests put a test-pattern input on air first (`spawn`).
//! - `soak_render_loop`: the Phase 0 acceptance test (10 min at 50 fps, zero missed frame).
//!   Ignored by default, run manually on the dev machine:
//!   `cargo test --release -p vma-engine --test render_loop -- --ignored --nocapture`
//!   Duration override: `VMA_SOAK_SECS=60`.

// Test code: panicking on failure is the intended behaviour.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stdout
)]

use std::time::{Duration, Instant};
use vma_compositor::{TEST_PATTERN_PERIOD_FRAMES, headless};
use vma_core::Rgb8;
use vma_core::{FrameRate, Resolution};
use vma_engine::{
    Command, EngineConfig, Format, FrameReader, InputSpec, InputStatus, Journal, OnAir,
    OutputConsumer, OutputFrame, RenderEngine, Source, State,
};
use vma_engine::{FullscreenSpec, OutputSpec};

struct Spawned {
    engine: RenderEngine,
    /// Program frames.
    reader: FrameReader,
    preview: FrameReader,
    thumbnails: FrameReader,
    fullscreen: FrameReader,
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: String,
    /// First frame index showing the test pattern (earlier frames are black).
    pattern_from: u64,
}

/// Spawns the engine with a test-pattern input on air.
fn spawn(rate: FrameRate, resolution: Resolution) -> Spawned {
    let mut spawned = spawn_with_journal(rate, resolution, Journal::Disabled);
    let engine = &spawned.engine;
    engine
        .commands()
        .send(
            Source::Script,
            Command::AddInput {
                spec: InputSpec::TestSource { rate, resolution },
                name: None,
            },
        )
        .unwrap();
    let feedback = engine.feedback();
    assert!(
        wait_for(Duration::from_secs(5), || matches!(
            feedback.on_air(),
            OnAir::Input(_)
        )),
        "test pattern never went on air"
    );
    spawned.pattern_from = feedback.last_frame() + 1;
    spawned
}

fn spawn_with_journal(rate: FrameRate, resolution: Resolution, journal: Journal) -> Spawned {
    let gpu = pollster::block_on(headless::request_gpu()).expect("GPU adapter required");
    let adapter = format!(
        "{} ({:?}, {:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
    );
    let config = EngineConfig {
        rate,
        resolution,
        ..EngineConfig::default()
    };
    let (engine, readers) =
        RenderEngine::spawn(gpu.device.clone(), gpu.queue.clone(), config, journal).unwrap();
    Spawned {
        engine,
        reader: readers.program,
        preview: readers.preview,
        thumbnails: readers.thumbnails,
        fullscreen: {
            let [first, _] = readers.fullscreens;
            first
        },
        device: gpu.device,
        queue: gpu.queue,
        adapter,
        pattern_from: 0,
    }
}

/// Short real-time run. Asserts that frames flow and are published in order; does not
/// assert zero missed frames (shared CI runners give no scheduling guarantee).
#[test]
fn runs_one_second() {
    let Spawned {
        mut engine,
        mut reader,
        adapter,
        device,
        ..
    } = spawn(FrameRate::FPS_50, Resolution::new(320, 180).unwrap());
    eprintln!("adapter: {adapter}");
    let mut last = 0;
    let mut updates = 0;
    let end = Instant::now() + Duration::from_secs(1);
    while Instant::now() < end {
        if reader.update() {
            let idx = reader.current_frame_index();
            assert!(idx >= last, "frame index went back: {last} -> {idx}");
            last = idx;
            updates += 1;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    engine.stop();
    let clock = engine.clock_stats().snapshot();
    let render = engine.render_stats().snapshot();
    eprintln!("{clock:?}\n{render:?}");
    assert!(clock.ticks >= 40, "only {} ticks in 1 s", clock.ticks);
    // Small picture: software adapters (WARP) cannot do 4 passes at 720p50 on CI runners.
    assert!(
        render.frames_rendered >= 40,
        "only {} frames rendered ({} skipped by GPU backpressure)",
        render.frames_rendered,
        render.gpu_dropped
    );
    assert!(updates >= 20, "reader saw only {updates} new frames");
    // GPU time of the ticks, when the adapter has timestamps (not every software one).
    let gpu = engine.render_stats().gpu_summary();
    eprintln!("GPU time per tick: {gpu:?}");
    // The measure itself must be valid commands (a refused resolve is a validation error).
    assert_eq!(render.gpu_errors, 0, "{render:?}");
    let timestamps =
        wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    if device.features().contains(timestamps) {
        assert!(
            gpu.count + 4 >= render.frames_rendered.min(40),
            "{gpu:?} for {render:?}"
        );
        assert!(gpu.max < Duration::from_millis(500), "{gpu:?}");
        // Every tick draws something: none takes no GPU time at all.
        assert!(gpu.p50 > Duration::ZERO, "{gpu:?}");
    } else {
        assert_eq!(gpu.count, 0, "{gpu:?}");
    }
}

/// Simulates the UI: each "UI frame" takes the newest Program frame (`update`), holds it while
/// "recording", then submits a GPU copy of one row of it, as egui sampling the texture would. The engine runs fast
/// (240 fps) so it constantly recycles the slots the consumer just released. Every copy
/// must contain exactly the frame the reader announced: a mismatch means the engine's
/// render overtook the consumer's read on the GPU (triple-buffer invariant broken).
///
/// Verified to fail when the invariant is broken (calling `update` and then waiting more than
/// one engine period before submitting the read of the released slot).
#[test]
fn triple_buffer_gpu_stress() {
    const W: u32 = 320;
    const H: u32 = 180;
    const ROW_BYTES: u32 = W * 4; // 1280: multiple of COPY_BYTES_PER_ROW_ALIGNMENT
    const MAX_COPIES: u32 = 800;
    // A row inside the bottom band of the test pattern (moving marker).
    const ROW: u32 = H - 10;

    let Spawned {
        mut engine,
        mut reader,
        device,
        queue,
        adapter,
        pattern_from,
        ..
    } = spawn(
        FrameRate::new(240, 1).unwrap(),
        Resolution::new(W, H).unwrap(),
    );
    eprintln!("adapter: {adapter}");

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("stress.staging"),
        size: u64::from(ROW_BYTES) * u64::from(MAX_COPIES),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut expected = Vec::new();
    let mut rng = 0x2545_F491_4F6C_DD1Du64;
    let mut started = false;
    let end = Instant::now() + Duration::from_secs(4);
    while expected.len() < MAX_COPIES as usize && Instant::now() < end {
        started |= reader.update();
        if !started || reader.current_frame_index() < pattern_from {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let slot = reader.current_slot();
        let frame = reader.current_frame_index();

        // Simulated UI recording time while holding the slot: 0..8 ms, often longer than
        // one engine period (4.2 ms), so the engine recycles the other slots meanwhile.
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        std::thread::sleep(Duration::from_micros(rng % 8000));

        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: reader.targets()[slot].texture(),
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: ROW, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: u64::from(ROW_BYTES) * expected.len() as u64,
                    bytes_per_row: Some(ROW_BYTES),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d {
                width: W,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        expected.push(frame);
    }
    engine.stop();
    assert!(
        expected.len() >= 300,
        "only {} UI frames simulated",
        expected.len()
    );

    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = slice.get_mapped_range().unwrap();
    let mut distinct = std::collections::BTreeSet::new();
    for (i, &frame) in expected.iter().enumerate() {
        let row = &data[i * ROW_BYTES as usize..(i + 1) * ROW_BYTES as usize];
        let first_white = row
            .as_chunks::<4>()
            .0
            .iter()
            .position(|px| px[0] > 128)
            .unwrap_or_else(|| panic!("copy {i}: no marker (uninitialised slot?)"));
        // Marker start = phase * (1 - 1/16) * W = (frame % 100) * 3 px at W = 320.
        assert_eq!(first_white % 3, 0, "copy {i}: unexpected marker position");
        let phase = first_white as u64 / 3;
        assert_eq!(
            phase,
            frame % TEST_PATTERN_PERIOD_FRAMES,
            "copy {i}: reader announced frame {frame}, GPU read another frame"
        );
        distinct.insert(frame);
    }
    eprintln!(
        "{} copies verified, {} distinct frames",
        expected.len(),
        distinct.len()
    );
    assert!(distinct.len() >= 100, "engine barely advanced");
}

/// Device loss (here forced by `Device::destroy`): no panic, rendering stops, the clock keeps
/// ticking, the loss is visible in the stats, and the engine still stops cleanly.
#[test]
fn device_lost_stops_rendering_not_the_clock() {
    let Spawned {
        mut engine, device, ..
    } = spawn(FrameRate::FPS_50, Resolution::new(320, 180).unwrap());
    std::thread::sleep(Duration::from_millis(200));
    let stats = engine.render_stats();
    assert!(!stats.snapshot().device_lost);
    assert!(stats.snapshot().frames_rendered > 0);

    device.destroy();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !stats.snapshot().device_lost {
        assert!(Instant::now() < deadline, "device loss never reported");
        std::thread::sleep(Duration::from_millis(10));
    }
    let rendered_at_loss = stats.snapshot().frames_rendered;
    let ticks_at_loss = engine.clock_stats().snapshot().ticks;
    std::thread::sleep(Duration::from_millis(300));

    let after = stats.snapshot();
    assert!(
        after.frames_rendered <= rendered_at_loss + 1,
        "still rendering after loss"
    );
    assert!(after.device_lost_ticks >= 5, "{after:?}");
    assert!(engine.clock_stats().snapshot().ticks >= ticks_at_loss + 5);
    let reason = stats.device_lost_reason().unwrap_or_default().to_owned();
    eprintln!("reason: {reason}; {after:?}");
    assert!(reason.contains("Destroyed"), "reason: {reason}");
    engine.stop();
}

/// The Windows soak of 2026-11-11 counted 42 errors of the window (surface reconfigured
/// during a resize) as the Program's: the window draws on the main thread.
#[test]
fn window_gpu_errors_are_counted_apart() {
    let Spawned {
        mut engine, device, ..
    } = spawn(FrameRate::FPS_50, Resolution::new(320, 180).unwrap());
    let stats = engine.render_stats();
    // Mapped for reading and writing at once: a validation error.
    let invalid_buffer = |thread: &str| {
        let device = device.clone();
        std::thread::Builder::new()
            .name(thread.into())
            .spawn(move || {
                let _ = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("invalid"),
                    size: 16,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
                    mapped_at_creation: false,
                });
            })
            .unwrap()
            .join()
            .unwrap();
    };
    let before = stats.snapshot();
    assert_eq!((before.gpu_errors, before.window_gpu_errors), (0, 0));

    invalid_buffer("main");
    let after = stats.snapshot();
    assert_eq!((after.gpu_errors, after.window_gpu_errors), (0, 1));

    invalid_buffer("vma-io");
    let after = stats.snapshot();
    assert_eq!((after.gpu_errors, after.window_gpu_errors), (1, 1));
    engine.stop();
}

#[test]
#[ignore = "10-minute soak test (Phase 0 acceptance); run manually on the dev machine"]
fn soak_render_loop() {
    let secs: u64 = std::env::var("VMA_SOAK_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    let Spawned {
        mut engine,
        mut reader,
        adapter,
        ..
    } = spawn(FrameRate::FPS_50, Resolution::HD_1080);
    let clock_stats = engine.clock_stats();
    let render_stats = engine.render_stats();

    // `spawn` already ran a few ticks to put the pattern on air: count from here.
    let ticks_at_start = clock_stats.snapshot().ticks;
    // Simulate a 60 Hz UI consuming frames, like the real app.
    let start = Instant::now();
    let end = start + Duration::from_secs(secs);
    let mut next_report = start + Duration::from_secs(60);
    while Instant::now() < end {
        reader.update();
        std::thread::sleep(Duration::from_micros(16_667));
        if Instant::now() >= next_report {
            let c = clock_stats.snapshot();
            let r = render_stats.snapshot();
            eprintln!(
                "[{:>4}s] ticks={} missed={} gpu_dropped={} fps={:.3} cpu avg={:?} max={:?} wake p99={:?} max={:?}",
                start.elapsed().as_secs(),
                c.ticks,
                c.missed,
                r.gpu_dropped,
                r.measured_fps,
                r.avg_cpu,
                r.max_cpu,
                c.wake.p99,
                c.max_lateness
            );
            next_report += Duration::from_secs(60);
        }
    }
    let elapsed = start.elapsed();
    engine.stop();
    let c = clock_stats.snapshot();
    let r = render_stats.snapshot();

    let expected_ticks = elapsed.as_secs_f64() * 50.0;
    println!("=== Phase 0 soak report ===");
    println!("adapter:          {adapter}");
    println!("duration:         {elapsed:?}");
    println!("rate:             {}", c.rate);
    println!(
        "ticks:            {} (expected ≈ {expected_ticks:.0})",
        c.ticks
    );
    println!("missed (clock):   {}", c.missed);
    println!("dropped (GPU):    {}", r.gpu_dropped);
    println!("frames rendered:  {}", r.frames_rendered);
    println!("cpu render avg:   {:?}", r.avg_cpu);
    println!("cpu render max:   {:?}", r.max_cpu);
    println!(
        "wake lateness:    p50 {:?} · p99 {:?} · p99.9 {:?} · max {:?} ({} samples)",
        c.wake.p50, c.wake.p99, c.wake.p999, c.wake.max, c.wake.count
    );

    assert_eq!(c.missed, 0, "missed frames on the clock");
    assert_eq!(r.gpu_dropped, 0, "frames dropped by GPU backpressure");
    let ticks = c.ticks - ticks_at_start;
    assert!(
        (ticks as f64 - expected_ticks).abs() <= 2.0,
        "tick count off: {ticks} during the run, expected ≈ {expected_ticks:.0}"
    );
}

/// Polls `cond` every millisecond for up to `timeout`.
fn wait_for(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    cond()
}

#[test]
fn commands_reach_the_render_thread_and_the_journal() {
    let dir = std::env::temp_dir().join(format!("vma-engine-journal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let Spawned { mut engine, .. } = spawn_with_journal(
        FrameRate::FPS_50,
        Resolution::new(320, 180).unwrap(),
        Journal::Directory(dir.clone()),
    );
    let commands = engine.commands();
    let state = engine.state();
    let feedback = engine.feedback();
    let color = |r| Command::AddInput {
        spec: InputSpec::Color {
            color: Rgb8::new(r, 0, 0),
        },
        name: None,
    };
    commands.send(Source::Ui, color(255)).unwrap();
    commands.send(Source::Ui, color(128)).unwrap();
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .inputs
        .len()
        == 2));
    let (a, b) = {
        let s = state.load();
        (s.inputs[0].id, s.inputs[1].id)
    };
    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Input(a)));

    // Cut: on air within a couple of ticks (real threads, no strict timing on CI).
    commands.send(Source::Ui, Command::Cut).unwrap();
    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Input(b)));

    // A 200 ms Fade runs on the render clock and swaps by itself.
    commands
        .send(
            Source::Ui,
            Command::SetTransition {
                button: 1,
                effect: vma_engine::Effect::Fade,
                duration_ms: 200,
            },
        )
        .unwrap();
    commands
        .send(Source::Ui, Command::Transition { button: 1 })
        .unwrap();
    assert!(wait_for(Duration::from_secs(1), || feedback.on_air()
        == OnAir::Mixing));
    assert!(wait_for(Duration::from_secs(3), || {
        let s = state.load();
        s.transition.is_none() && s.program == Some(a)
    }));
    assert_eq!(state.load().preview, Some(b));
    assert!(wait_for(Duration::from_secs(1), || feedback.on_air()
        == OnAir::Input(a)));

    commands
        .send(
            Source::Api,
            Command::SetPreview {
                input: vma_core::InputId(42),
            },
        )
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || engine
        .control_stats()
        .rejected()
        == 1));

    let final_state = (*state.load()).clone();
    engine.stop();
    assert_eq!(engine.journal_stats().dropped(), 0);

    let mut text = String::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        text += &std::fs::read_to_string(entry.unwrap().path()).unwrap();
    }
    assert!(text.lines().count() >= 7, "journal:\n{text}");
    let fresh = State::new(Format {
        rate: FrameRate::FPS_50,
        resolution: Resolution::new(320, 180).unwrap(),
    });
    assert_eq!(vma_engine::replay(fresh, &text).unwrap(), final_state);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[derive(Clone, Copy)]
enum Out {
    Program,
    Preview,
    Thumbnails,
    Fullscreen,
}

/// Waits for a frame at or after `min_frame` on `out`, then reads it back whole. The reader
/// holds that slot until its next `update`, so the read is safe.
fn read_frame(spawned: &mut Spawned, out: Out, min_frame: u64) -> (Vec<u8>, u32) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        let reader = match out {
            Out::Program => &mut spawned.reader,
            Out::Preview => &mut spawned.preview,
            Out::Thumbnails => &mut spawned.thumbnails,
            Out::Fullscreen => &mut spawned.fullscreen,
        };
        reader.update();
        if reader.current_frame_index() >= min_frame {
            let target = &reader.targets()[reader.current_slot()];
            let img = vma_compositor::readback::read_rgba8(&spawned.device, &spawned.queue, target)
                .unwrap();
            return (img, target.resolution().width());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("no frame at or after {min_frame}");
}

fn pixel(img: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    img[i..i + 4].try_into().unwrap()
}

/// Centre pixel of the newest Program frame at or after `min_frame`.
fn center_pixel(spawned: &mut Spawned, min_frame: u64) -> [u8; 4] {
    let (img, w) = read_frame(spawned, Out::Program, min_frame);
    pixel(&img, w, w / 2, 90)
}

#[test]
fn program_pixels_follow_cut_and_fade() {
    let mut spawned = spawn_with_journal(
        FrameRate::FPS_50,
        Resolution::new(320, 180).unwrap(),
        Journal::Disabled,
    );
    let commands = spawned.engine.commands();
    let feedback = spawned.engine.feedback();
    let state = spawned.engine.state();
    let red = Rgb8::new(255, 0, 0);
    let blue = Rgb8::new(0, 0, 255);
    for color in [red, blue] {
        commands
            .send(
                Source::Ui,
                Command::AddInput {
                    spec: InputSpec::Color { color },
                    name: None,
                },
            )
            .unwrap();
    }
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .inputs
        .len()
        == 2));
    let (a, b) = {
        let s = state.load();
        (s.inputs[0].id, s.inputs[1].id)
    };

    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Input(a)));
    let from = feedback.last_frame() + 1;
    assert_eq!(center_pixel(&mut spawned, from), [255, 0, 0, 255]);

    // Preview shows blue; the thumbnails show both inputs in their cells.
    let (img, w) = read_frame(&mut spawned, Out::Preview, from);
    assert_eq!(pixel(&img, w, w / 2, 90), [0, 0, 255, 255]);
    let (img, w) = read_frame(&mut spawned, Out::Thumbnails, from);
    for (id, want) in [(a, [255, 0, 0, 255]), (b, [0, 0, 255, 255])] {
        let cell = spawned
            .thumbnails
            .cell_of(id)
            .expect("input has a thumbnail");
        let (x, y, cw, ch) = vma_compositor::thumbnails::cell_rect(cell).unwrap();
        assert_eq!(
            pixel(&img, w, x + cw / 2, y + ch / 2),
            want,
            "thumbnail of {id}"
        );
    }

    commands.send(Source::Ui, Command::Cut).unwrap();
    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Input(b)));
    let from = feedback.last_frame() + 1;
    assert_eq!(center_pixel(&mut spawned, from), [0, 0, 255, 255]);

    // Button 3: 1500 ms Fade back to red. Mid-way, both colours are visible.
    commands
        .send(Source::Ui, Command::Transition { button: 3 })
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Mixing));
    let from = feedback.last_frame() + 10;
    let [r, g, b_, _] = center_pixel(&mut spawned, from);
    assert!(
        r > 0 && r < 255 && b_ > 0 && b_ < 255 && g == 0,
        "mid-fade: {r} {g} {b_}"
    );
    assert_eq!(u16::from(r) + u16::from(b_), 255, "gamma mix: codes add up");

    assert!(wait_for(Duration::from_secs(4), || feedback.on_air()
        == OnAir::Input(a)));
    let from = feedback.last_frame() + 1;
    assert_eq!(center_pixel(&mut spawned, from), [255, 0, 0, 255]);
    spawned.engine.stop();
}

/// Output test double: frame index and centre luma of every frame.
struct Luma(crossbeam_channel::Sender<(u64, u8)>);

impl OutputConsumer for Luma {
    fn consume(&mut self, frame: std::sync::Arc<OutputFrame>) {
        let (w, h) = (frame.luma_stride(), frame.resolution.height() as usize);
        let _ = self.0.send((frame.index, frame.luma()[h / 2 * w + w / 2]));
    }
}

#[test]
fn fade_to_black_darkens_the_outputs_not_the_program_view() {
    // B11: 500 ms at 50p = 25 ticks to black on the outputs, back on the second command;
    // the Program the UI shows stays white throughout.
    let mut spawned = spawn_with_journal(
        FrameRate::FPS_50,
        Resolution::new(320, 180).unwrap(),
        Journal::Disabled,
    );
    let commands = spawned.engine.commands();
    let feedback = spawned.engine.feedback();
    let send = |command| commands.send(Source::Ui, command).unwrap();
    send(Command::AddInput {
        spec: InputSpec::Color { color: Rgb8::WHITE },
        name: None,
    });
    assert!(wait_for(Duration::from_secs(2), || matches!(
        feedback.on_air(),
        OnAir::Input(_)
    )));
    let (tx, rx) = crossbeam_channel::unbounded();
    let hub = spawned.engine.outputs();
    hub.attach(vma_core::OutputId(1), Box::new(Luma(tx)))
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || hub.active() > 0));
    send(Command::SetFadeToBlackDuration { ms: 500 });
    // On air is not yet drawn: on a software adapter (WARP, CI Windows, run 46262108755) the
    // first output frames can precede the white input's first picture. Start from white.
    assert!(
        wait_for(Duration::from_secs(5), || rx.try_iter().any(|s| s.1 == 235)),
        "no white output frame"
    );
    std::thread::sleep(Duration::from_millis(200));
    // What came meanwhile is white too: the fade has not started.
    let _ = rx.try_iter().count();

    send(Command::FadeToBlack);
    assert!(wait_for(Duration::from_secs(3), || feedback
        .fade_to_black()
        == 1.0));
    let from = feedback.last_frame() + 1;
    assert_eq!(center_pixel(&mut spawned, from), [255, 255, 255, 255]);
    std::thread::sleep(Duration::from_millis(100));
    send(Command::FadeToBlack);
    assert!(wait_for(Duration::from_secs(3), || feedback
        .fade_to_black()
        == 0.0));
    // Read-back frames lag behind the render (much more on a software adapter): wait for one
    // rendered after the fade ended.
    let back = feedback.last_frame() + 1;
    let mut seen: Vec<(u64, u8)> = Vec::new();
    assert!(
        wait_for(Duration::from_secs(5), || {
            seen.extend(rx.try_iter());
            seen.last().is_some_and(|s| s.0 >= back)
        }),
        "no output frame after the fade"
    );
    hub.detach(vma_core::OutputId(1));
    spawned.engine.stop();

    assert_eq!(seen.first().map(|s| s.1), Some(235), "white before the FTB");
    assert_eq!(seen.last().map(|s| s.1), Some(235), "white again after");
    let first_black = seen.iter().position(|s| s.1 == 16).expect("black frames");
    let fading = &seen[..first_black];
    let start = fading
        .iter()
        .position(|s| s.1 < 235)
        .expect("intermediate frames");
    // Frame indices, not counts: a frame the engine could not read back leaves a gap (often
    // under WARP), even the first or last of the fade. Tick k (1 to 25) of the fade shows
    // Y' = 235 − 219 k / 25; the level of the first intermediate frame seen gives its k.
    let level = |k: u64| 235.0 - 219.0 * k as f64 / 25.0;
    let (first, y) = fading[start];
    let k0 = ((235.0 - f64::from(y)) * 25.0 / 219.0).round() as u64;
    let tick_one = first + 1 - k0;
    for &(index, y) in &fading[start..] {
        let k = index + 1 - tick_one;
        assert!(k < 25, "still fading at tick {k}: {seen:?}");
        assert!(
            (f64::from(y) - level(k)).abs() <= 1.0,
            "frame {index} (tick {k}) at {y}: {seen:?}"
        );
    }
    // Black from tick 25 on, until the return.
    assert!(seen[first_black].0 + 1 - tick_one >= 25, "{seen:?}");
}

#[test]
fn fullscreen_frames_show_the_program_after_ftb_while_on() {
    // B12 (engine side): the full-screen frames are published only while the output is on,
    // carry the FTB (the UI's Program view does not), and need no read-back.
    let mut spawned = spawn_with_journal(
        FrameRate::FPS_50,
        Resolution::new(320, 180).unwrap(),
        Journal::Disabled,
    );
    let commands = spawned.engine.commands();
    let feedback = spawned.engine.feedback();
    let state = spawned.engine.state();
    let send = |command| commands.send(Source::Ui, command).unwrap();
    send(Command::AddInput {
        spec: InputSpec::Color { color: Rgb8::WHITE },
        name: None,
    });
    assert!(wait_for(Duration::from_secs(2), || matches!(
        feedback.on_air(),
        OnAir::Input(_)
    )));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!spawned.fullscreen.update(), "nothing published while off");

    send(Command::AddOutput {
        spec: OutputSpec::Fullscreen(FullscreenSpec {
            screen: Some("DP-2".into()),
            source: Default::default(),
        }),
        name: None,
    });
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .outputs
        .iter()
        .any(|o| o.spec.is_fullscreen())));
    let fs = state.load().outputs.last().unwrap().id;
    send(Command::StartOutput { output: fs });
    let from = feedback.last_frame() + 2;
    let centre = |spawned: &mut Spawned, out, from| {
        let (img, w) = read_frame(spawned, out, from);
        pixel(&img, w, w / 2, 90)
    };
    assert_eq!(centre(&mut spawned, Out::Fullscreen, from), [255; 4]);

    send(Command::SetFadeToBlackDuration { ms: 0 });
    send(Command::FadeToBlack);
    assert!(wait_for(Duration::from_secs(3), || feedback
        .fade_to_black()
        == 1.0));
    let from = feedback.last_frame() + 1;
    assert_eq!(
        centre(&mut spawned, Out::Fullscreen, from),
        [0, 0, 0, 255],
        "black on the screen"
    );
    assert_eq!(
        centre(&mut spawned, Out::Program, from),
        [255; 4],
        "white in the UI's Program view"
    );
    send(Command::FadeToBlack);
    assert!(wait_for(Duration::from_secs(3), || feedback
        .fade_to_black()
        == 0.0));
    let from = feedback.last_frame() + 1;
    assert_eq!(centre(&mut spawned, Out::Fullscreen, from), [255; 4]);

    send(Command::StopOutput { output: fs });
    assert!(wait_for(Duration::from_secs(2), || !state
        .load()
        .output(fs)
        .unwrap()
        .status
        .is_on()));
    // The plan reaches the render thread on its next tick.
    std::thread::sleep(Duration::from_millis(100));
    spawned.fullscreen.update();
    let last = spawned.fullscreen.current_frame_index();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!spawned.fullscreen.update(), "published after the stop");
    assert_eq!(spawned.fullscreen.current_frame_index(), last);
    let render = spawned.engine.render_stats().snapshot();
    assert_eq!(render.outputs_read, 0, "no read-back for the screen alone");
    spawned.engine.stop();
}

/// Adds an input fed from outside (a file spec: no `io-gst` yet, so nothing opens it) and
/// attaches a 320 × 180 RGBA feed to it.
/// Phase 5, E12 (engine side, ADR 0014): a full screen showing the MultiView gets Preview,
/// Program and the inputs in their cells, with their tally borders; they follow a Cut.
#[test]
fn a_full_screen_shows_the_multiview() {
    use vma_compositor::multiview::{MultiviewLayout, cell_layout, cells};
    let size = Resolution::new(640, 360).unwrap();
    let mut spawned = spawn_with_journal(FrameRate::FPS_50, size, Journal::Disabled);
    let commands = spawned.engine.commands();
    let feedback = spawned.engine.feedback();
    let state = spawned.engine.state();
    let send = |command| commands.send(Source::Ui, command).unwrap();
    for (r, g) in [(220, 20), (20, 200)] {
        send(Command::AddInput {
            spec: InputSpec::Color {
                color: Rgb8::new(r, g, 30),
            },
            name: None,
        });
    }
    send(Command::AddOutput {
        spec: OutputSpec::Fullscreen(FullscreenSpec {
            screen: None,
            source: vma_engine::ViewSource::Multiview,
        }),
        name: None,
    });
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .outputs
        .iter()
        .any(|o| o.spec.is_fullscreen())));
    let fs = state.load().outputs.last().unwrap().id;
    send(Command::StartOutput { output: fs });
    let (rects, _) = cells(MultiviewLayout::PlusEight, size);
    let at = |n: usize| {
        let (picture, _) = cell_layout(rects[n], true, false, 360.0);
        (
            picture,
            (picture.x + picture.w / 2.0) as u32,
            (picture.y + picture.h / 2.0) as u32,
        )
    };
    let red = |p: [u8; 4]| p[0] > 180 && p[1] < 60;
    let green = |p: [u8; 4]| p[1] > 160 && p[0] < 60;
    let check = |spawned: &mut Spawned,
                 program: &dyn Fn([u8; 4]) -> bool,
                 preview: &dyn Fn([u8; 4]) -> bool| {
        let from = feedback.last_frame() + 3;
        let (img, w) = read_frame(spawned, Out::Fullscreen, from);
        let (_, x, y) = at(0);
        assert!(
            preview(pixel(&img, w, x, y)),
            "Preview cell {:?}",
            pixel(&img, w, x, y)
        );
        let (picture, x, y) = at(1);
        assert!(
            program(pixel(&img, w, x, y)),
            "Program cell {:?}",
            pixel(&img, w, x, y)
        );
        let border = pixel(&img, w, picture.x as u32 - 2, y);
        assert!(border[0] > 180 && border[1] < 60, "red border {border:?}");
        let (_, x, y) = at(2);
        assert!(
            red(pixel(&img, w, x, y)),
            "first input cell {:?}",
            pixel(&img, w, x, y)
        );
        let (_, x, y) = at(3);
        assert!(
            green(pixel(&img, w, x, y)),
            "second input cell {:?}",
            pixel(&img, w, x, y)
        );
    };
    check(&mut spawned, &red, &green);
    send(Command::Cut);
    assert!(wait_for(Duration::from_secs(2), || state.load().program
        == Some(state.load().inputs[1].id)));
    check(&mut spawned, &green, &red);
}

fn add_fed_input(spawned: &Spawned) -> (vma_core::InputId, vma_engine::FrameSink) {
    add_fed_input_with(spawned, vma_core::AlphaMode::Opaque)
}

/// [`add_fed_input`] whose pictures are read with `alpha`.
fn add_fed_input_with(
    spawned: &Spawned,
    alpha: vma_core::AlphaMode,
) -> (vma_core::InputId, vma_engine::FrameSink) {
    let state = spawned.engine.state();
    let before = state.load().inputs.len();
    spawned
        .engine
        .commands()
        .send(
            Source::Script,
            Command::AddInput {
                spec: InputSpec::File {
                    path: "fed.mkv".into(),
                },
                name: None,
            },
        )
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .inputs
        .len()
        > before));
    let id = state.load().inputs.last().unwrap().id;
    let sink = spawned
        .engine
        .feeds()
        .create(
            id,
            vma_core::PixelFormat::Rgba,
            Resolution::new(320, 180).unwrap(),
            vma_core::ColorInfo::RGB_FULL,
            alpha,
            Some(FrameRate::FPS_50),
        )
        .unwrap();
    assert!(
        wait_for(Duration::from_secs(2), || matches!(
            state.load().input(id).map(|i| i.status),
            Some(InputStatus::Live { source: Some(_) })
        )),
        "{id} never went live"
    );
    (id, sink)
}

fn solid(rgb: [u8; 3]) -> Vec<u8> {
    [rgb[0], rgb[1], rgb[2], 255].repeat(320 * 180)
}

/// D1 / D2 end to end: a picture with alpha in overlay channel 1 is keyed over the Program
/// (its view and the outputs), a colour in channel 2 fades in over the Program and out
/// again; the FTB covers the overlays on the outputs; the Preview never shows them.
#[test]
fn overlays_are_keyed_over_the_program_under_the_ftb() {
    use vma_core::OverlayChannel;
    let mut spawned = spawn_with_journal(
        FrameRate::FPS_50,
        Resolution::new(320, 180).unwrap(),
        Journal::Disabled,
    );
    let commands = spawned.engine.commands();
    let feedback = spawned.engine.feedback();
    let send = |command| commands.send(Source::Ui, command).unwrap();
    let state = spawned.engine.state();
    for color in [Rgb8::new(0, 0, 255), Rgb8::WHITE, Rgb8::new(0, 255, 0)] {
        send(Command::AddInput {
            spec: InputSpec::Color { color },
            name: None,
        });
    }
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .inputs
        .len()
        == 3));
    let (blue, white, green) = {
        let s = state.load();
        (s.inputs[0].id, s.inputs[1].id, s.inputs[2].id)
    };
    send(Command::SetPreview { input: green });
    let (keyed, mut sink) = add_fed_input_with(&spawned, vma_core::AlphaMode::Straight);
    sink.push_packed(&[255, 0, 0, 128].repeat(320 * 180), 0)
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Input(blue)));
    let one = OverlayChannel::new(1).unwrap();
    let two = OverlayChannel::new(2).unwrap();
    send(Command::SetOverlayTransition {
        channel: one,
        effect: vma_engine::Effect::Cut,
        duration_ms: 0,
    });
    send(Command::OverlayIn {
        channel: one,
        input: keyed,
    });
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .overlay(one)
        .shows(keyed)));
    let from = feedback.last_frame() + 2;
    // Red at α 128 over blue, on the encoded values: 128 and 127, within a code.
    let [r, g, b, a] = center_pixel(&mut spawned, from);
    assert!(
        r.abs_diff(128) <= 1 && g == 0 && b.abs_diff(127) <= 1 && a == 255,
        "{r} {g} {b}"
    );
    let (img, w) = read_frame(&mut spawned, Out::Preview, from);
    assert_eq!(
        pixel(&img, w, w / 2, 90),
        [0, 255, 0, 255],
        "Preview without overlay"
    );

    // Channel 2: white fades in over 500 ms (25 ticks) on top of channel 1.
    send(Command::OverlayIn {
        channel: two,
        input: white,
    });
    let started = feedback.last_frame();
    let [r, _, _, _] = center_pixel(&mut spawned, started + 10);
    assert!(r > 128 && r < 255, "half-way: {r}");
    let [r, g, b, _] = center_pixel(&mut spawned, started + 30);
    assert_eq!([r, g, b], [255, 255, 255], "white on top");

    // FTB at once: black on the outputs, overlays included; the Program view keeps them.
    let (tx, rx) = crossbeam_channel::unbounded();
    let hub = spawned.engine.outputs();
    hub.attach(vma_core::OutputId(1), Box::new(Luma(tx)))
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || hub.active() > 0));
    let mut seen: Vec<(u64, u8)> = Vec::new();
    let until = |index: u64, seen: &mut Vec<(u64, u8)>| {
        assert!(
            wait_for(Duration::from_secs(5), || {
                seen.extend(rx.try_iter());
                seen.last().is_some_and(|s| s.0 >= index)
            }),
            "no output frame after {index}"
        );
        seen.last().map(|s| s.1)
    };
    assert_eq!(
        until(feedback.last_frame() + 1, &mut seen),
        Some(235),
        "white overlay out"
    );
    send(Command::SetFadeToBlackDuration { ms: 0 });
    send(Command::FadeToBlack);
    assert!(wait_for(Duration::from_secs(3), || feedback
        .fade_to_black()
        == 1.0));
    assert_eq!(
        until(feedback.last_frame() + 1, &mut seen),
        Some(16),
        "FTB over the overlays"
    );
    let from = feedback.last_frame() + 1;
    assert_eq!(center_pixel(&mut spawned, from), [255, 255, 255, 255]);
    send(Command::FadeToBlack);

    // Both out: Off at once for channel 2, channel 1 by its Cut; the Program is blue again.
    send(Command::OverlayOff { channel: two });
    send(Command::OverlayOut { channel: one });
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .overlays
        .iter()
        .all(|o| !o.on)));
    let from = feedback.last_frame() + 2;
    assert_eq!(center_pixel(&mut spawned, from), [0, 0, 255, 255]);
    hub.detach(vma_core::OutputId(1));
    spawned.engine.stop();
}

/// A picture pushed into a feed shows in the Program, the Preview and the thumbnails; the
/// per-input statistics count it.
#[test]
fn feed_pictures_reach_program_preview_and_thumbnails() {
    let mut spawned = spawn_with_journal(
        FrameRate::FPS_50,
        Resolution::new(320, 180).unwrap(),
        Journal::Disabled,
    );
    let feedback = spawned.engine.feedback();
    let (a, mut sink_a) = add_fed_input(&spawned);
    let (b, mut sink_b) = add_fed_input(&spawned);
    // First input on air, second in Preview (state rules). Black until the first picture.
    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Input(a)));
    let from = feedback.last_frame() + 1;
    assert_eq!(center_pixel(&mut spawned, from), [0, 0, 0, 255]);

    sink_a.push_packed(&solid([0, 200, 0]), 0).unwrap();
    sink_b.push_packed(&solid([0, 0, 200]), 0).unwrap();
    let from = feedback.last_frame() + 2;
    assert_eq!(center_pixel(&mut spawned, from), [0, 200, 0, 255]);
    let (img, w) = read_frame(&mut spawned, Out::Preview, from);
    assert_eq!(pixel(&img, w, w / 2, 90), [0, 0, 200, 255]);
    let (img, w) = read_frame(&mut spawned, Out::Thumbnails, from);
    for (id, want) in [(a, [0, 200, 0, 255]), (b, [0, 0, 200, 255])] {
        let cell = spawned
            .thumbnails
            .cell_of(id)
            .expect("input has a thumbnail");
        let (x, y, cw, ch) = vma_compositor::thumbnails::cell_rect(cell).unwrap();
        assert_eq!(
            pixel(&img, w, x + cw / 2, y + ch / 2),
            want,
            "thumbnail of {id}"
        );
    }

    // A new picture replaces the old one on the next tick; the old one is not shown again.
    sink_a.push_packed(&solid([200, 0, 0]), 1).unwrap();
    let from = feedback.last_frame() + 2;
    assert_eq!(center_pixel(&mut spawned, from), [200, 0, 0, 255]);

    let stats = spawned.engine.input_stats().get(a).expect("stats of a");
    let s = stats.snapshot();
    assert_eq!((s.received, s.skipped, s.last_source_frame), (2, 0, 1));
    assert_eq!(s.shown, 2);
    assert!(s.repeated > 0, "a still picture is repeated on every tick");
    assert_eq!(spawned.engine.input_stats().load().len(), 2);
}

/// A12: 20 inputs added, fed by a 50p source, cut to the Program, then removed while the
/// engine renders: every one is seen on air with its own colour, nothing is left behind,
/// and the clock misses no frame.
#[test]
fn hot_add_and_remove_without_missed_frames() {
    let mut spawned = spawn(FrameRate::FPS_50, Resolution::new(320, 180).unwrap());
    let commands = spawned.engine.commands();
    let feedback = spawned.engine.feedback();
    let state = spawned.engine.state();
    let missed_before = spawned.engine.clock_stats().snapshot().missed;
    for cycle in 0..20u8 {
        let (id, mut sink) = add_fed_input(&spawned);
        let colour = [10 + cycle * 10, 255 - cycle * 10, 128];
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let source = {
            let stop = std::sync::Arc::clone(&stop);
            let picture = solid(colour);
            std::thread::spawn(move || {
                let mut k = 0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    sink.push_packed(&picture, k).unwrap();
                    k += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                // Still fine after the input is gone (the feed is detached).
                sink.push_packed(&picture, k).unwrap();
            })
        };
        commands
            .send(Source::Script, Command::CutDirect { input: id })
            .unwrap();
        assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
            == OnAir::Input(id)));
        let from = feedback.last_frame() + 2;
        let [r, g, b] = colour;
        assert_eq!(
            center_pixel(&mut spawned, from),
            [r, g, b, 255],
            "cycle {cycle}"
        );
        commands
            .send(Source::Script, Command::RemoveInput { input: id })
            .unwrap();
        assert!(wait_for(Duration::from_secs(2), || state
            .load()
            .input(id)
            .is_none()));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        source.join().unwrap();
    }
    assert!(wait_for(Duration::from_secs(2), || spawned
        .engine
        .input_stats()
        .load()
        .is_empty()));
    let clock = spawned.engine.clock_stats().snapshot();
    let render = spawned.engine.render_stats().snapshot();
    eprintln!("adapter: {}\n{clock:?}\n{render:?}", spawned.adapter);
    assert_eq!(
        clock.missed - missed_before,
        0,
        "missed frames during hot add / remove"
    );
    assert_eq!(render.gpu_errors, 0);
}

/// Phase 5, E3: loading a project of 10 inputs while the Program runs costs the clock no
/// frame; each load gives the project's show.
#[test]
fn loading_a_project_costs_no_frame() {
    let mut spawned = spawn(FrameRate::FPS_50, Resolution::new(320, 180).unwrap());
    let commands = spawned.engine.commands();
    let state = spawned.engine.state();
    let missed_before = spawned.engine.clock_stats().snapshot().missed;
    let show = |shade: u8| {
        let mut s = vma_engine::State::new(vma_engine::Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::new(320, 180).unwrap(),
        });
        for n in 0..10u8 {
            s.apply(&Command::AddInput {
                spec: vma_engine::InputSpec::Color {
                    color: vma_core::Rgb8::new(shade, n * 20, 0),
                },
                name: Some(format!("Couleur {n}")),
            })
            .unwrap();
        }
        s.project()
    };
    let (a, b) = (show(40), show(200));
    for cycle in 0..10 {
        let project = if cycle % 2 == 0 { &a } else { &b };
        commands
            .send(Source::Script, project.clone().load())
            .unwrap();
        assert!(
            wait_for(Duration::from_secs(2), || state.load().project()
                == *project),
            "cycle {cycle}: {:?}",
            state.load().load_problems
        );
        let from = spawned.engine.feedback().last_frame() + 2;
        let [r, ..] = center_pixel(&mut spawned, from);
        assert_eq!(r, project.inputs[0].spec_color_red(), "cycle {cycle}");
    }
    let clock = spawned.engine.clock_stats().snapshot();
    eprintln!("adapter: {}\n{clock:?}", spawned.adapter);
    assert_eq!(
        clock.missed - missed_before,
        0,
        "missed frames while loading"
    );
}

trait ColorRed {
    fn spec_color_red(&self) -> u8;
}

impl ColorRed for vma_engine::ProjectInput {
    fn spec_color_red(&self) -> u8 {
        match &self.spec {
            vma_engine::InputSpec::Color { color } => color.r,
            other => panic!("{other:?}"),
        }
    }
}

/// ADR 0004, amendment 1: a producer pushing about 40 times faster than the master rate
/// never shows a torn or foreign picture and costs the clock no frame; every picture pushed
/// is published or counted as `upload_busy`, every one published is shown or skipped (at
/// most one still waiting at the end).
#[test]
fn flooding_producer_never_tears_nor_misses() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    const PALETTE: [[u8; 3]; 4] = [[200, 0, 0], [0, 200, 0], [0, 0, 200], [200, 200, 0]];
    let mut spawned = spawn(FrameRate::FPS_50, Resolution::new(320, 180).unwrap());
    let feedback = spawned.engine.feedback();
    let (id, sink) = add_fed_input(&spawned);
    spawned
        .engine
        .commands()
        .send(Source::Script, Command::CutDirect { input: id })
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Input(id)));
    let missed_before = spawned.engine.clock_stats().snapshot().missed;

    let stop = Arc::new(AtomicBool::new(false));
    let producer = {
        let stop = Arc::clone(&stop);
        let pictures: Vec<Vec<u8>> = PALETTE.iter().map(|&c| solid(c)).collect();
        let mut sink = sink;
        std::thread::spawn(move || {
            let (mut pushed, mut slowest) = (0u64, Duration::ZERO);
            while !stop.load(Ordering::Relaxed) {
                let started = Instant::now();
                sink.push_packed(&pictures[(pushed % 4) as usize], pushed)
                    .unwrap();
                slowest = slowest.max(started.elapsed());
                pushed += 1;
                std::thread::sleep(Duration::from_micros(500));
            }
            (pushed, slowest, sink)
        })
    };
    let mut from = feedback.last_frame() + 2;
    let mut colours = std::collections::BTreeSet::new();
    for _ in 0..40 {
        let (img, w) = read_frame(&mut spawned, Out::Program, from);
        let first = pixel(&img, w, 0, 0);
        assert!(
            PALETTE.iter().any(|&[r, g, b]| first == [r, g, b, 255]),
            "foreign picture {first:?}"
        );
        assert!(
            img.as_chunks::<4>().0.iter().all(|p| *p == first),
            "torn picture at frame {from}"
        );
        colours.insert(first);
        from = spawned.reader.current_frame_index() + 1;
    }
    stop.store(true, Ordering::Relaxed);
    let (pushed, slowest, sink) = producer.join().unwrap();
    let s = sink.stats().snapshot();
    let clock = spawned.engine.clock_stats().snapshot();
    eprintln!(
        "adapter: {}\npushed {pushed}, slowest push {slowest:?}\n{s:?}",
        spawned.adapter
    );
    assert!(colours.len() > 1, "the picture never changed: {colours:?}");
    assert_eq!(pushed, s.received + s.upload_busy, "{s:?}");
    assert!(
        s.received - (s.shown + s.skipped) <= 1,
        "pictures unaccounted for: {s:?}"
    );
    assert!(
        s.skipped > 0,
        "the producer was not faster than the master: {s:?}"
    );
    assert_eq!(clock.missed - missed_before, 0, "missed frames");
    assert_eq!(spawned.engine.render_stats().snapshot().gpu_errors, 0);
}

/// Output test double: frame index, and the luma of the left half (where the stinger is
/// transparent: the Program) and of the right half (the stinger's grey).
struct Halves(crossbeam_channel::Sender<(u64, u8, u8)>);

impl OutputConsumer for Halves {
    fn consume(&mut self, frame: std::sync::Arc<OutputFrame>) {
        let w = frame.luma_stride();
        let row = &frame.luma()[90 * w..91 * w];
        let _ = self.0.send((frame.index, row[w / 4], row[3 * w / 4]));
    }
}

/// Grey of stinger picture `k`, and back from an output's luma (NV12, limited range).
fn stinger_grey(k: u64) -> u8 {
    20 + 10 * k as u8
}

fn picture_from_luma(y: u8) -> Option<u64> {
    let grey = (f64::from(y) - 16.0) * 255.0 / 219.0;
    let k = ((grey - 20.0) / 10.0).round();
    ((0.0..=19.0).contains(&k) && (grey - 20.0 - 10.0 * k).abs() < 3.0).then_some(k as u64)
}

/// D8 end to end: a stinger of 20 pictures, cut point 200 ms (tick 10), played over a cut
/// from black to white: on the outputs, its tick k shows its picture k, the Program under it
/// is A before the cut tick and B from it, the stinger is gone after its last picture and the
/// Program stays B; none repeated.
#[test]
fn a_stinger_plays_picture_by_picture_and_cuts_at_its_tick() {
    use vma_engine::{Effect, IoEvent, StingerSlot};
    let mut spawned = spawn_with_journal(
        FrameRate::FPS_50,
        Resolution::new(320, 180).unwrap(),
        Journal::Disabled,
    );
    let port = spawned.engine.take_io_port().unwrap();
    let commands = spawned.engine.commands();
    let feedback = spawned.engine.feedback();
    let send = |command| commands.send(Source::Ui, command).unwrap();
    let state = spawned.engine.state();
    for color in [Rgb8::BLACK, Rgb8::WHITE] {
        send(Command::AddInput {
            spec: InputSpec::Color { color },
            name: None,
        });
    }
    assert!(wait_for(Duration::from_secs(2), || state
        .load()
        .inputs
        .len()
        == 2));
    let b = state.load().inputs[1].id;
    send(Command::SetPreview { input: b });

    // `vma-io`'s part: the ring, and a producer that fills it from the file.
    let one = StingerSlot::new(1).unwrap();
    let mut sink = port
        .feeds
        .create_stinger(
            one,
            vma_core::PixelFormat::Rgba,
            Resolution::new(320, 180).unwrap(),
            vma_core::ColorInfo::RGB_FULL,
            vma_core::AlphaMode::Straight,
            FrameRate::FPS_50,
            20,
        )
        .unwrap();
    let stats = sink.stats();
    let producer = std::thread::spawn(move || {
        for k in 0..20u64 {
            let grey = stinger_grey(k);
            let picture: Vec<u8> = (0..180)
                .flat_map(|_| {
                    (0..320).flat_map(move |x| {
                        if x < 160 {
                            [0, 0, 0, 0]
                        } else {
                            [grey, grey, grey, 255]
                        }
                    })
                })
                .collect();
            while sink.push_packed(k, &picture).unwrap().is_err() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        sink
    });
    send(Command::SetStinger {
        slot: one,
        file: Some("wipe.webm".into()),
        cut_point_ms: Some(200),
    });
    port.events
        .send(IoEvent::StingerReady {
            slot: one,
            file: "wipe.webm".into(),
            frames: 20,
            rate: FrameRate::FPS_50,
            resolution: Resolution::new(320, 180).unwrap(),
            alpha: vma_core::AlphaMode::Straight,
        })
        .unwrap();
    send(Command::SetTransition {
        button: 1,
        effect: Effect::Stinger(one),
        duration_ms: 0,
    });
    assert!(wait_for(Duration::from_secs(2), || matches!(
        state.load().stinger(one).status,
        vma_engine::StingerStatus::Ready { .. }
    )));
    // Preloaded: the first 16 pictures in the ring before the transition.
    std::thread::sleep(Duration::from_millis(200));

    let (tx, rx) = crossbeam_channel::unbounded();
    let hub = spawned.engine.outputs();
    hub.attach(vma_core::OutputId(1), Box::new(Halves(tx)))
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || hub.active() > 0));
    // Ticks not rendered or not read back, and frames the output's queue lost.
    let drops = |e: &RenderEngine| {
        let s = e.render_stats().snapshot();
        let queue = e
            .outputs()
            .counters(vma_core::OutputId(1))
            .map_or(0, |c| c.dropped);
        s.gpu_dropped + s.output_dropped + queue
    };
    let dropped_before = drops(&spawned.engine);
    send(Command::Transition { button: 1 });
    assert!(wait_for(Duration::from_secs(2), || feedback
        .started()
        .is_some()));
    let (_, t0) = feedback.started().unwrap();
    let mut seen = Vec::new();
    assert!(
        wait_for(Duration::from_secs(5), || {
            seen.extend(rx.try_iter());
            seen.last().is_some_and(|f: &(u64, u8, u8)| f.0 >= t0 + 25)
        }),
        "no output frames"
    );
    // A tick the engine could not render or read back (slow software GPU) has no output
    // frame: counted by the engine, it is no fault of the stinger. Every frame delivered
    // shows the right picture.
    let at = |n: u64| seen.iter().find(|f| f.0 == n).copied();
    let (black, white) = (16u8, 235u8);
    let mut missing = 0;
    for k in 0..20 {
        let Some((_, left, right)) = at(t0 + k) else {
            missing += 1;
            continue;
        };
        assert_eq!(
            picture_from_luma(right),
            Some(k),
            "tick {k}: stinger picture"
        );
        let program = if k >= 10 { white } else { black };
        assert!(left.abs_diff(program) <= 2, "tick {k}: Program {left}");
    }
    for n in t0 + 20..t0 + 25 {
        let Some((_, left, right)) = at(n) else {
            missing += 1;
            continue;
        };
        assert!(
            left.abs_diff(white) <= 2 && right.abs_diff(white) <= 2,
            "after: B alone"
        );
    }
    let dropped = drops(&spawned.engine) - dropped_before;
    eprintln!("stinger: {missing} output frames missing, {dropped} counted drops");
    assert!(
        missing <= dropped,
        "{missing} frames missing, {dropped} counted"
    );
    let s = state.load();
    assert_eq!(s.program, Some(b), "Program = B at the end");
    assert_eq!(stats.snapshot().repeated, 0);
    assert_eq!(stats.snapshot().plays, 1);
    drop(producer.join().unwrap());
}

/// 8A.4 (H2, H3 end to end): a title input is laid out on its own thread and drawn on air;
/// its fields reach the picture; its exit animation hides it and its entry animation brings
/// it back, at the pictures' time.
#[test]
fn a_title_is_laid_out_and_drawn_on_air() {
    use vma_engine::{TitleMotion, TitleTemplate};
    let mut spawned = spawn_with_journal(
        FrameRate::FPS_50,
        Resolution::new(640, 360).unwrap(),
        Journal::Disabled,
    );
    let commands = spawned.engine.commands();
    let feedback = spawned.engine.feedback();
    let state = spawned.engine.state();
    commands
        .send(
            Source::Ui,
            Command::AddInput {
                spec: InputSpec::Title {
                    template: TitleTemplate::Builtin("bandeau".into()),
                },
                name: None,
            },
        )
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || !state
        .load()
        .inputs
        .is_empty()));
    let title = state.load().inputs[0].id;
    assert!(wait_for(Duration::from_secs(2), || feedback.on_air()
        == OnAir::Input(title)));
    // Its template's fields reach the state once laid out (the API and the shortcuts read
    // them there).
    assert!(wait_for(Duration::from_secs(5), || state.load().inputs[0]
        .title
        .as_ref()
        .is_some_and(|t| t
            .template
            .fields
            .iter()
            .any(|f| f.name == "Nom"))));
    // The bar of « bandeau » (canvas 96, 846, 820 × 104) at a third of 1920 × 1080: its
    // colour #C81E2D over the Program's black, once the layout thread has drawn it.
    let bar = |spawned: &mut Spawned| {
        let from = feedback.last_frame() + 1;
        let (img, w) = read_frame(spawned, Out::Program, from);
        pixel(&img, w, 200, 290)
    };
    let red = |p: [u8; 4]| p[0] > 150 && p[1] < 60 && p[2] < 80;
    let black = |p: [u8; 4]| p[0] < 10 && p[1] < 10 && p[2] < 10;
    let end = Instant::now() + Duration::from_secs(3);
    while !red(bar(&mut spawned)) {
        assert!(
            Instant::now() < end,
            "the title never showed: {:?}",
            bar(&mut spawned)
        );
    }
    // A name is written (white glyphs where the default text was not): some pixel of the
    // name's box becomes light.
    commands
        .send(
            Source::Ui,
            Command::SetTitleFields {
                input: title,
                fields: vec![("Nom".into(), "WWWWWWWWWWWWWWWW".into())],
            },
        )
        .unwrap();
    let light = |spawned: &mut Spawned| {
        let from = feedback.last_frame() + 1;
        let (img, w) = read_frame(spawned, Out::Program, from);
        (50..290).any(|x| pixel(&img, w, x, 298)[1] > 200)
    };
    let end = Instant::now() + Duration::from_secs(3);
    while !light(&mut spawned) {
        assert!(Instant::now() < end, "the name never showed");
    }
    // Out: faded away in 250 ms, then hidden.
    commands
        .send(
            Source::Ui,
            Command::TitleAnimate {
                input: title,
                motion: TitleMotion::Out,
                at_ns: None,
            },
        )
        .unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    while !black(bar(&mut spawned)) {
        assert!(
            Instant::now() < end,
            "the title never left: {:?}",
            bar(&mut spawned)
        );
    }
    // In: wiped in again.
    commands
        .send(
            Source::Ui,
            Command::TitleAnimate {
                input: title,
                motion: TitleMotion::In,
                at_ns: None,
            },
        )
        .unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    while !red(bar(&mut spawned)) {
        assert!(Instant::now() < end, "the title never came back");
    }
}

/// H10 (8A): the cost of titles. The Program at 1080p50 with the test pattern, first alone,
/// then with four titles in overlays 1–4 (a lower third, a running clock, a scrolling ticker,
/// a title), each playing its exit and its entry in turn every second: no missed tick, no
/// frame dropped, and the GPU and CPU time per tick of both runs.
/// `cargo test --release -p vma-engine --test render_loop titles_cost -- --ignored --nocapture`
/// (`VMA_TITLES_SECS`, 30 by default).
#[test]
#[ignore = "cost measure (H10); run on the dev machine, figures in ROADMAP.md"]
fn titles_cost() {
    use vma_core::OverlayChannel;
    use vma_engine::{ClockAction, TitleMotion, TitleTemplate};
    let secs: u64 = std::env::var("VMA_TITLES_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let measure = |titles: bool| {
        let Spawned {
            mut engine,
            mut reader,
            adapter,
            ..
        } = spawn(FrameRate::FPS_50, Resolution::HD_1080);
        let commands = engine.commands();
        let state = engine.state();
        let mut ids = Vec::new();
        if titles {
            for template in ["bandeau", "chrono", "defilant", "titre"] {
                commands
                    .send(
                        Source::Script,
                        Command::AddInput {
                            spec: InputSpec::Title {
                                template: TitleTemplate::Builtin(template.into()),
                            },
                            name: None,
                        },
                    )
                    .unwrap();
            }
            assert!(wait_for(Duration::from_secs(5), || state
                .load()
                .inputs
                .iter()
                .filter(|i| i.title.is_some())
                .count()
                == 4));
            ids = state
                .load()
                .inputs
                .iter()
                .filter(|i| i.title.is_some())
                .map(|i| i.id)
                .collect();
            let long = "Un défilant assez long pour remplir l'écran · ".repeat(6);
            let commands_list = [
                Command::SetTitleFields {
                    input: ids[2],
                    fields: vec![("Texte".into(), long)],
                },
                Command::TitleClock {
                    input: ids[1],
                    clock: 0,
                    action: ClockAction::Set { ms: 600_000 },
                    at_ns: None,
                },
                Command::TitleClock {
                    input: ids[1],
                    clock: 0,
                    action: ClockAction::Start,
                    at_ns: None,
                },
            ];
            for c in commands_list {
                commands.send(Source::Script, c).unwrap();
            }
            for (channel, id) in OverlayChannel::ALL.into_iter().zip(&ids) {
                commands
                    .send(
                        Source::Script,
                        Command::OverlayIn {
                            channel,
                            input: *id,
                        },
                    )
                    .unwrap();
            }
            // Laid out before the measure.
            assert!(wait_for(Duration::from_secs(10), || ids.iter().all(|id| {
                state
                    .load()
                    .input(*id)
                    .and_then(|i| i.title.as_ref())
                    .is_some_and(|t| !t.template.fields.is_empty())
            })));
        }
        let clock = engine.clock_stats();
        let missed_before = clock.snapshot().missed;
        let start = Instant::now();
        let mut next_anim = start;
        let mut turn = 0usize;
        while start.elapsed() < Duration::from_secs(secs) {
            reader.update();
            if titles && Instant::now() >= next_anim {
                // One title leaves, the previous one comes back: animations all the time.
                let motion = if turn.is_multiple_of(2) {
                    TitleMotion::Out
                } else {
                    TitleMotion::In
                };
                let input = ids[(turn / 2) % ids.len()];
                commands
                    .send(
                        Source::Script,
                        Command::TitleAnimate {
                            input,
                            motion,
                            at_ns: None,
                        },
                    )
                    .unwrap();
                turn += 1;
                next_anim += Duration::from_millis(500);
            }
            std::thread::sleep(Duration::from_micros(16_667));
        }
        engine.stop();
        let c = clock.snapshot();
        let r = engine.render_stats().snapshot();
        let cpu = engine.render_stats().cpu_summary();
        let gpu = engine.render_stats().gpu_summary();
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        println!(
            "{} — {}: {secs} s, {} ticks, {} missed, {} dropped (GPU)",
            adapter,
            if titles {
                "4 titres animés"
            } else {
                "mire seule"
            },
            c.ticks,
            c.missed - missed_before,
            r.gpu_dropped
        );
        for (name, s) in [("CPU par tick", cpu.total), ("GPU par tick", gpu)] {
            println!(
                "  {name}: p50 {:.3} ms, p99 {:.3} ms, p99.9 {:.3} ms, max {:.3} ms ({} mesures)",
                ms(s.p50),
                ms(s.p99),
                ms(s.p999),
                ms(s.max),
                s.count
            );
        }
        assert_eq!(c.missed - missed_before, 0, "missed ticks");
        assert_eq!(r.gpu_dropped, 0, "frames dropped by the GPU");
    };
    measure(false);
    measure(true);
}

/// H10 (8B.4): four sport titles in overlays 1–4 at 1080p50 — the score with the match clock
/// running, two suspensions and a time-out, a player, a suspension with its clock, a goal —
/// an animation every 500 ms and a goal every 2 s (the score and the goal laid out again):
/// no missed tick, no frame dropped, and the GPU and CPU time per tick.
/// `cargo test --release -p vma-engine --test render_loop match_cost -- --ignored --nocapture`
/// (`VMA_TITLES_SECS`, 30 by default).
#[test]
#[ignore = "cost measure (H10); run on the dev machine, figures in ROADMAP.md"]
fn match_cost() {
    use vma_core::OverlayChannel;
    use vma_engine::{
        ClockAction, MatchAction, Player, Team, TeamSide, TitleMotion, TitleSubject, TitleTemplate,
    };
    let secs: u64 = std::env::var("VMA_TITLES_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let Spawned {
        mut engine,
        mut reader,
        adapter,
        ..
    } = spawn(FrameRate::FPS_50, Resolution::HD_1080);
    let commands = engine.commands();
    let state = engine.state();
    let send = |c: Command| commands.send(Source::Script, c).unwrap();
    let mut home = Team::of(TeamSide::Home);
    home.name = "Besançon".into();
    home.players = (1..=16)
        .map(|n| Player {
            number: n,
            first: format!("Joueuse {n}"),
            last: format!("Nom {n}"),
            ..Player::default()
        })
        .collect();
    send(Command::SetTeam {
        side: TeamSide::Home,
        team: home,
    });
    let gesture = |action| Command::Match {
        action,
        at_ns: None,
    };
    send(gesture(MatchAction::Clock(ClockAction::Start)));
    for (side, number) in [(TeamSide::Home, 7), (TeamSide::Away, 12)] {
        send(gesture(MatchAction::Suspension { side, number }));
    }
    for template in ["score", "joueur", "exclusion", "but"] {
        send(Command::AddInput {
            spec: InputSpec::Title {
                template: TitleTemplate::Builtin(template.into()),
            },
            name: None,
        });
    }
    assert!(wait_for(Duration::from_secs(5), || state
        .load()
        .inputs
        .iter()
        .filter(|i| i.title.is_some())
        .count()
        == 4));
    let ids: Vec<_> = state
        .load()
        .inputs
        .iter()
        .filter(|i| i.title.is_some())
        .map(|i| i.id)
        .collect();
    for id in &ids[1..] {
        send(Command::SetTitleSubject {
            input: *id,
            subject: Some(TitleSubject {
                team: TeamSide::Home,
                player: Some(7),
                player2: None,
            }),
        });
    }
    for (channel, id) in OverlayChannel::ALL.into_iter().zip(&ids) {
        send(Command::OverlayIn {
            channel,
            input: *id,
        });
    }
    assert!(wait_for(Duration::from_secs(10), || ids.iter().all(|id| {
        state
            .load()
            .input(*id)
            .and_then(|i| i.title.as_ref())
            .is_some_and(|t| !t.template.fields.is_empty())
    })));
    let clock = engine.clock_stats();
    let missed_before = clock.snapshot().missed;
    let start = Instant::now();
    let (mut next_anim, mut next_goal) = (start, start);
    let mut turn = 0usize;
    while start.elapsed() < Duration::from_secs(secs) {
        reader.update();
        let now = Instant::now();
        if now >= next_anim {
            let motion = if turn.is_multiple_of(2) {
                TitleMotion::Out
            } else {
                TitleMotion::In
            };
            // The score stays; the three others come and go.
            let input = ids[1 + (turn / 2) % 3];
            send(Command::TitleAnimate {
                input,
                motion,
                at_ns: None,
            });
            turn += 1;
            next_anim += Duration::from_millis(500);
        }
        if now >= next_goal {
            send(gesture(MatchAction::Score {
                side: TeamSide::Home,
                delta: 1,
                scorer: Some(7),
            }));
            next_goal += Duration::from_secs(2);
        }
        std::thread::sleep(Duration::from_micros(16_667));
    }
    engine.stop();
    let c = clock.snapshot();
    let r = engine.render_stats().snapshot();
    let cpu = engine.render_stats().cpu_summary();
    let gpu = engine.render_stats().gpu_summary();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "{adapter} — 4 titres sport: {secs} s, {} ticks, {} missed, {} dropped (GPU)",
        c.ticks,
        c.missed - missed_before,
        r.gpu_dropped
    );
    for (name, s) in [("CPU par tick", cpu.total), ("GPU par tick", gpu)] {
        println!(
            "  {name}: p50 {:.3} ms, p99 {:.3} ms, p99.9 {:.3} ms, max {:.3} ms ({} mesures)",
            ms(s.p50),
            ms(s.p99),
            ms(s.p999),
            ms(s.max),
            s.count
        );
    }
    assert_eq!(c.missed - missed_before, 0, "missed ticks");
    assert_eq!(r.gpu_dropped, 0, "frames dropped by the GPU");
}
