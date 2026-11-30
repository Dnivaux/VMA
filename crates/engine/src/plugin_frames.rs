//! Pictures for the automates (Phase 7C, ADR 0020 § 5): the thumbnails of the inputs (cells of
//! the atlas the render thread already paints) and of the Program (reduced by
//! [`vma_compositor::Shrink`]), read back at most [`MAX_PLUGIN_FPS`] times a second while
//! someone wants them, never otherwise.
//!
//! As the outputs' readback ring (`readback.rs`): [`RING`] `MAP_READ` buffers whose ownership
//! goes with an atomic state, `FREE` → `PENDING` (copies recorded, mapping requested on
//! submission) → `MAPPED` (render thread, after its poll) → `READING` (handed to the reader)
//! → `FREE` (the reader copied and unmapped it). The render thread never waits: without a free
//! buffer, the pictures of that tick are not read back (counted). The buffers are made at the
//! first [`PluginFrames::set_fps`], on the caller's thread, never on the render thread.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use vma_compositor::thumbnails::{
    ATLAS_CELLS, THUMBNAIL_HEIGHT, THUMBNAIL_WIDTH, cell_rect, thumbnail_resolution,
};
use vma_compositor::{RenderTarget, Shrink};
use vma_core::{FrameRate, InputId};

/// Most pictures a second.
pub const MAX_PLUGIN_FPS: u32 = 10;
/// Cells of one reading: the Program, then up to [`ATLAS_CELLS`] inputs.
pub const PLUGIN_CELLS: usize = ATLAS_CELLS + 1;
/// Bytes of one thumbnail: RGBA8, rows of `THUMBNAIL_WIDTH × 4` bytes (a multiple of
/// `COPY_BYTES_PER_ROW_ALIGNMENT`, so the rows are packed).
pub const CELL_BYTES: usize = (THUMBNAIL_WIDTH * THUMBNAIL_HEIGHT * 4) as usize;
const ROW_BYTES: u32 = THUMBNAIL_WIDTH * 4;
const _: () = assert!(ROW_BYTES.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));

/// Buffers: at 10 pictures a second, the reader has 100 ms for each.
const RING: usize = 2;

const FREE: u8 = 0;
const PENDING: u8 = 1;
const MAPPED: u8 = 2;
const READING: u8 = 3;
const FAILED: u8 = 4;

#[derive(Debug)]
struct Slot {
    buffer: wgpu::Buffer,
    state: AtomicU8,
    frame: AtomicU64,
    /// Cells used (the Program included).
    count: AtomicU32,
    /// Input of each cell after the Program: its id + 1.
    inputs: [AtomicU32; ATLAS_CELLS],
}

#[derive(Debug)]
struct Ring {
    slots: [Slot; RING],
}

#[derive(Debug)]
struct Shared {
    device: wgpu::Device,
    fps: AtomicU32,
    ring: OnceLock<Ring>,
    ready_tx: crossbeam_channel::Sender<usize>,
    ready_rx: crossbeam_channel::Receiver<usize>,
    read: AtomicU64,
    dropped: AtomicU64,
}

/// The automates' pictures: who wants them and how often, and the readings to take
/// (clonable).
#[derive(Debug, Clone)]
pub struct PluginFrames {
    shared: Arc<Shared>,
}

/// One reading, mapped: give it back by [`PluginFrames::read`].
#[derive(Debug)]
pub struct PluginFrame {
    slot: usize,
}

impl PluginFrames {
    pub(crate) fn new(device: wgpu::Device) -> Self {
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(RING);
        Self {
            shared: Arc::new(Shared {
                device,
                fps: AtomicU32::new(0),
                ring: OnceLock::new(),
                ready_tx,
                ready_rx,
                read: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
            }),
        }
    }

    /// Pictures a second wanted (clamped to [`MAX_PLUGIN_FPS`]; 0 stops). The first time, the
    /// buffers are made here (2 × 15 Mo).
    pub fn set_fps(&self, fps: u32) {
        let fps = fps.min(MAX_PLUGIN_FPS);
        if fps > 0 {
            let device = &self.shared.device;
            self.shared.ring.get_or_init(|| Ring {
                slots: std::array::from_fn(|i| Slot {
                    buffer: device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some(&format!("plugin.readback[{i}]")),
                        size: (CELL_BYTES * PLUGIN_CELLS) as u64,
                        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }),
                    state: AtomicU8::new(FREE),
                    frame: AtomicU64::new(0),
                    count: AtomicU32::new(0),
                    inputs: std::array::from_fn(|_| AtomicU32::new(0)),
                }),
            });
        }
        self.shared.fps.store(fps, Ordering::Relaxed);
    }

    pub fn fps(&self) -> u32 {
        self.shared.fps.load(Ordering::Relaxed)
    }

    /// Readings taken, and pictures not read back because both buffers were in use.
    pub fn counts(&self) -> (u64, u64) {
        (
            self.shared.read.load(Ordering::Relaxed),
            self.shared.dropped.load(Ordering::Relaxed),
        )
    }

    /// The next reading, waiting at most `timeout`.
    pub fn next(&self, timeout: Duration) -> Option<PluginFrame> {
        self.shared
            .ready_rx
            .recv_timeout(timeout)
            .ok()
            .map(|slot| PluginFrame { slot })
    }

    /// Hands each cell of `frame` to `cell` — its input (`None`: the Program, first) and its
    /// pixels ([`CELL_BYTES`], RGBA8 R'G'B' Rec.709 full range, opaque) —, then gives the
    /// buffer back. Returns the master frame index of the reading; `None` if the buffer could
    /// not be read.
    pub fn read(
        &self,
        frame: PluginFrame,
        mut cell: impl FnMut(Option<InputId>, &[u8]),
    ) -> Option<u64> {
        let slot = self.shared.ring.get()?.slots.get(frame.slot)?;
        let index = slot.frame.load(Ordering::Relaxed);
        let count = slot.count.load(Ordering::Relaxed) as usize;
        let read = match slot.buffer.slice(..).get_mapped_range() {
            Ok(mapped) => {
                for (n, pixels) in mapped
                    .as_chunks::<CELL_BYTES>()
                    .0
                    .iter()
                    .take(count)
                    .enumerate()
                {
                    let input = n
                        .checked_sub(1)
                        .and_then(|i| slot.inputs.get(i))
                        .and_then(|v| v.load(Ordering::Relaxed).checked_sub(1))
                        .map(InputId);
                    cell(input, pixels.as_slice());
                }
                Some(index)
            }
            Err(error) => {
                tracing::error!(%error, "plugin readback buffer not readable");
                None
            }
        };
        slot.buffer.unmap();
        slot.state.store(FREE, Ordering::Release);
        read
    }
}

/// Render-thread side.
#[derive(Debug)]
pub(crate) struct PluginFramesWriter {
    shared: Arc<Shared>,
    shrink: Shrink,
    /// The Program of each triple-buffer slot, as the shrink reads it.
    programs: [wgpu::BindGroup; 3],
    thumbnail: RenderTarget,
    rate: FrameRate,
    in_flight: VecDeque<usize>,
}

impl PluginFramesWriter {
    pub(crate) fn new(
        frames: &PluginFrames,
        device: &wgpu::Device,
        programs: [&RenderTarget; 3],
        rate: FrameRate,
    ) -> Self {
        let shrink = Shrink::new(device, THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT);
        let programs = programs.map(|p| shrink.bind(device, p.view()));
        Self {
            shared: Arc::clone(&frames.shared),
            shrink,
            programs,
            thumbnail: RenderTarget::new(device, thumbnail_resolution(), "plugin.program"),
            rate,
            in_flight: VecDeque::with_capacity(RING),
        }
    }

    /// Whether frame `frame` is read back (then the atlas must be painted on it).
    pub(crate) fn due(&self, frame: u64) -> bool {
        let fps = u64::from(self.shared.fps.load(Ordering::Relaxed));
        if fps == 0 || self.shared.ring.get().is_none() {
            return false;
        }
        let per_second = u64::from(self.rate.num()).div_ceil(u64::from(self.rate.den()).max(1));
        let period = per_second.div_ceil(fps).max(1);
        frame.is_multiple_of(period)
    }

    /// Records the Program's thumbnail and the copies of the Program and of the `inputs`'
    /// atlas cells (`(cell, input)`) into a free buffer, mapped on submission. After the
    /// Program and the atlas of this tick are recorded. No allocation.
    pub(crate) fn encode(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        program_slot: usize,
        atlas: &RenderTarget,
        frame: u64,
        inputs: impl Iterator<Item = (usize, InputId)>,
    ) {
        let Some(ring) = self.shared.ring.get() else {
            return;
        };
        let Some((index, slot)) = ring
            .slots
            .iter()
            .enumerate()
            .find(|(_, s)| s.state.load(Ordering::Acquire) == FREE)
        else {
            self.shared.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let Some(program) = self.programs.get(program_slot) else {
            return;
        };
        slot.state.store(PENDING, Ordering::Relaxed);
        self.shrink.encode(encoder, program, &self.thumbnail);
        let extent = wgpu::Extent3d {
            width: THUMBNAIL_WIDTH,
            height: THUMBNAIL_HEIGHT,
            depth_or_array_layers: 1,
        };
        let copy = |encoder: &mut wgpu::CommandEncoder, source: wgpu::TexelCopyTextureInfo, n| {
            encoder.copy_texture_to_buffer(
                source,
                wgpu::TexelCopyBufferInfo {
                    buffer: &slot.buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: (n * CELL_BYTES) as u64,
                        bytes_per_row: Some(ROW_BYTES),
                        rows_per_image: None,
                    },
                },
                extent,
            );
        };
        copy(encoder, self.thumbnail.texture().as_image_copy(), 0);
        let mut count = 1;
        for (cell, input) in inputs {
            let (Some((x, y, _, _)), Some(value)) = (cell_rect(cell), slot.inputs.get(count - 1))
            else {
                continue;
            };
            let source = wgpu::TexelCopyTextureInfo {
                texture: atlas.texture(),
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            };
            copy(encoder, source, count);
            value.store(input.0.saturating_add(1), Ordering::Relaxed);
            count += 1;
        }
        slot.count.store(count as u32, Ordering::Relaxed);
        slot.frame.store(frame, Ordering::Relaxed);
        let shared = Arc::clone(&self.shared);
        // Boxed by wgpu: one small allocation per reading (as the outputs' readback).
        encoder.map_buffer_on_submit(&slot.buffer, wgpu::MapMode::Read, .., move |result| {
            let state = if result.is_ok() { MAPPED } else { FAILED };
            if let Some(slot) = shared.ring.get().and_then(|r| r.slots.get(index)) {
                slot.state.store(state, Ordering::Release);
            }
        });
        self.in_flight.push_back(index);
    }

    /// Hands the readings mapped since the last call to the reader, in order (after the
    /// device's poll). One the reader does not take (nobody reads) is given back at once.
    pub(crate) fn collect(&mut self) {
        let Some(ring) = self.shared.ring.get() else {
            return;
        };
        while let Some(&index) = self.in_flight.front() {
            let Some(slot) = ring.slots.get(index) else {
                self.in_flight.pop_front();
                continue;
            };
            match slot.state.load(Ordering::Acquire) {
                MAPPED => {
                    slot.state.store(READING, Ordering::Relaxed);
                    if self.shared.ready_tx.try_send(index).is_ok() {
                        self.shared.read.fetch_add(1, Ordering::Relaxed);
                    } else {
                        slot.buffer.unmap();
                        slot.state.store(FREE, Ordering::Release);
                    }
                }
                FAILED => slot.state.store(FREE, Ordering::Release),
                _ => break,
            }
            self.in_flight.pop_front();
        }
    }
}
