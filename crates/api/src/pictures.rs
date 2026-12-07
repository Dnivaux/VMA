//! The automates' pictures in a shared file (ADR 0020 § 5, `docs/specs/api-native.md`).
//!
//! While at least one automate subscribes, a `vma-pictures` thread takes the engine's readings
//! (the Program and the inputs, 320 × 180) and writes them into a file mapped in memory
//! (`/dev/shm` under Linux, the temporary folder elsewhere; this machine only, 0600), which any
//! program can map and read without talking to VMA. Layout, little-endian:
//!
//! ```text
//! header (64 bytes)
//!   0  b"VMAPICT1"
//!   8  u32 version (1)       12 u32 width (320)        16 u32 height (180)
//!  20  u32 cells at most (65) 24 u32 bytes of a bank   28 u32 bytes of the header (64)
//!  32  u64 published: readings written (0: none yet); the latest is in bank (published − 1) % 2
//!  40  u64 writing: the reading being written (its bank is (writing − 1) % 2)
//! bank 0 at 64, bank 1 at 64 + bank bytes
//!   0  u64 master frame index n   8 u32 cells in this reading   12 u32 (0)
//!  16  cells × 48 bytes: u32 input id (0xFFFFFFFF: the Program), u32 its number (1 = first
//!      input; 0: the Program), 36 bytes its key (ASCII, zero-filled), u32 (0)
//! 4096 pixels: cells × 230 400 bytes, RGBA8, rows of 1280 bytes, R'G'B' Rec.709 full range
//! ```
//!
//! A reader loads `published` (acquire), copies bank `(published − 1) % 2`, then loads
//! `writing`: the copy is whole if `writing < published + 2` (the writer has not started on
//! that bank again); otherwise it reads again.

// Mapping a file and its two counters is `unsafe` (another process may touch them): see the
// SAFETY comments below.
#![allow(unsafe_code)]

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use memmap2::MmapMut;
use vma_core::InputId;
use vma_engine::{CELL_BYTES, PLUGIN_CELLS, StateReader};

pub const MAGIC: &[u8; 8] = b"VMAPICT1";
/// Size of a picture (the engine's thumbnails: `CELL_BYTES` = width × height × 4).
pub const WIDTH: u32 = 320;
pub const HEIGHT: u32 = 180;
const _: () = assert!(CELL_BYTES == (WIDTH * HEIGHT * 4) as usize);
pub const VERSION: u32 = 1;
pub const HEADER_BYTES: usize = 64;
/// Offset of the pixels in a bank.
pub const PIXELS_OFFSET: usize = 4096;
pub const CELL_ENTRY_BYTES: usize = 48;
pub const BANK_BYTES: usize = PIXELS_OFFSET + PLUGIN_CELLS * CELL_BYTES;
pub const FILE_BYTES: usize = HEADER_BYTES + 2 * BANK_BYTES;
const PUBLISHED: usize = 32;
const WRITING: usize = 40;
const _: () = assert!(16 + PLUGIN_CELLS * CELL_ENTRY_BYTES <= PIXELS_OFFSET);

/// Where the engine's readings come from (the engine's `PluginFrames`; a fake in tests).
pub trait PictureSource: Send + Sync {
    /// Pictures a second wanted (0: none).
    fn set_fps(&self, fps: u32);
    /// The next reading, waiting at most `timeout`: each cell to `cell` (input, pixels;
    /// `None`: the Program), then its master frame index.
    fn next(&self, timeout: Duration, cell: &mut dyn FnMut(Option<InputId>, &[u8])) -> Option<u64>;
}

impl PictureSource for vma_engine::PluginFrames {
    fn set_fps(&self, fps: u32) {
        Self::set_fps(self, fps);
    }

    fn next(&self, timeout: Duration, cell: &mut dyn FnMut(Option<InputId>, &[u8])) -> Option<u64> {
        let frame = Self::next(self, timeout)?;
        self.read(frame, cell)
    }
}

/// Where the file is made.
fn default_dir() -> PathBuf {
    let shm = Path::new("/dev/shm");
    if cfg!(target_os = "linux") && shm.is_dir() {
        shm.to_path_buf()
    } else {
        std::env::temp_dir()
    }
}

/// The mapped file, written by `vma-pictures` only.
struct SharedFile {
    map: MmapMut,
    path: PathBuf,
}

impl SharedFile {
    fn create(path: &Path) -> std::io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(path)?;
        file.set_len(FILE_BYTES as u64)?;
        // SAFETY: the file is VMA's own (a name with its process id, made just now, 0600); its
        // size was set above and VMA never changes it. Other processes only read it, by the
        // protocol of the module; this process writes it from one thread only.
        let mut map = unsafe { MmapMut::map_mut(&file)? };
        let header = map
            .get_mut(..HEADER_BYTES)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        header.fill(0);
        let fields: [(usize, &[u8]); 7] = [
            (0, MAGIC),
            (8, &VERSION.to_le_bytes()),
            (12, &WIDTH.to_le_bytes()),
            (16, &HEIGHT.to_le_bytes()),
            (20, &(PLUGIN_CELLS as u32).to_le_bytes()),
            (24, &(BANK_BYTES as u32).to_le_bytes()),
            (28, &(HEADER_BYTES as u32).to_le_bytes()),
        ];
        for (at, bytes) in fields {
            if let Some(field) = header.get_mut(at..at + bytes.len()) {
                field.copy_from_slice(bytes);
            }
        }
        Ok(Self {
            map,
            path: path.to_path_buf(),
        })
    }

    /// The counter at `offset` of the header.
    fn counter(&mut self, offset: usize) -> &AtomicU64 {
        let pointer = self.map.as_mut_ptr().wrapping_add(offset).cast::<u64>();
        // SAFETY: `offset` is 32 or 40, inside the header of a mapping at least that long,
        // and 8-aligned (the mapping starts on a page). Other processes only read it; in
        // this process it is only reached through this atomic, never through the slices.
        unsafe { AtomicU64::from_ptr(pointer) }
    }

    /// Writes reading number `number` (from 1) into its bank: cells as `(input id, number,
    /// key)`, and their pixels one after the other.
    fn write(&mut self, number: u64, frame: u64, cells: &[(u32, u32, [u8; 36])], pixels: &[u8]) {
        self.counter(WRITING).store(number, Ordering::Relaxed);
        fence(Ordering::Release);
        let bank = HEADER_BYTES + ((number - 1) % 2) as usize * BANK_BYTES;
        if let Some(out) = self.map.get_mut(bank..bank + BANK_BYTES) {
            put(out, 0, &frame.to_le_bytes());
            put(out, 8, &(cells.len() as u32).to_le_bytes());
            for (n, (id, position, key)) in cells.iter().enumerate() {
                let at = 16 + n * CELL_ENTRY_BYTES;
                put(out, at, &id.to_le_bytes());
                put(out, at + 4, &position.to_le_bytes());
                put(out, at + 8, key);
            }
            put(out, PIXELS_OFFSET, pixels);
        }
        self.counter(PUBLISHED).store(number, Ordering::Release);
    }
}

fn put(out: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(field) = out.get_mut(at..at + bytes.len()) {
        field.copy_from_slice(bytes);
    }
}

impl Drop for SharedFile {
    fn drop(&mut self) {
        // Unmapped first: Windows does not remove a mapped file.
        if let Ok(empty) = MmapMut::map_anon(1) {
            drop(std::mem::replace(&mut self.map, empty));
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The subscribers, the file, the thread.
pub(crate) struct Pictures {
    source: Arc<dyn PictureSource>,
    state: StateReader,
    /// Each subscribing connection and the pace it asked.
    wanted: Mutex<Vec<(u32, u32)>>,
    /// The file, once made (`Err`: it could not be).
    file: Mutex<Option<Result<PathBuf, String>>>,
    stop: Arc<AtomicBool>,
    /// `vma-pictures`, joined by [`Self::stop`]: never left running while the process exits
    /// (it may hold the last reference to GPU buffers).
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// The shared file, once an automate asked for it.
    shm: Mutex<Option<SharedFile>>,
    /// The web controller's thumbnails (ADR 0022 § 4), coded here while a page wants them.
    web: Mutex<Option<Arc<crate::web_state::Images>>>,
}

/// The web controller's place in `wanted` (automates' connections count from 1).
const WEB: u32 = u32::MAX;
/// JPEG quality of the web controller's thumbnails.
const JPEG_QUALITY: u8 = 75;

impl Pictures {
    pub(crate) fn new(source: Arc<dyn PictureSource>, state: StateReader) -> Arc<Self> {
        Arc::new(Self {
            source,
            state,
            wanted: Mutex::new(Vec::new()),
            file: Mutex::new(None),
            shm: Mutex::new(None),
            web: Mutex::new(None),
            stop: Arc::new(AtomicBool::new(false)),
            thread: Mutex::new(None),
        })
    }

    /// Connection `connection` wants `fps` pictures a second (0: no more). The file's path, or
    /// why there is none.
    pub(crate) fn subscribe(
        self: &Arc<Self>,
        connection: u32,
        fps: u32,
    ) -> Result<PathBuf, String> {
        let path = {
            let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
            file.get_or_insert_with(|| self.start()).clone()
        }?;
        let mut wanted = self.wanted.lock().unwrap_or_else(PoisonError::into_inner);
        wanted.retain(|(c, _)| *c != connection);
        if fps > 0 {
            wanted.push((connection, fps));
        }
        self.source
            .set_fps(wanted.iter().map(|(_, f)| *f).max().unwrap_or(0));
        Ok(path)
    }

    /// The connection ended.
    pub(crate) fn leave(&self, connection: u32) {
        let mut wanted = self.wanted.lock().unwrap_or_else(PoisonError::into_inner);
        let before = wanted.len();
        wanted.retain(|(c, _)| *c != connection);
        if wanted.len() != before {
            self.source
                .set_fps(wanted.iter().map(|(_, f)| *f).max().unwrap_or(0));
        }
    }

    /// Makes the file and starts `vma-pictures`.
    fn start(self: &Arc<Self>) -> Result<PathBuf, String> {
        let path = default_dir().join(format!("vma-pictures-{}", std::process::id()));
        let file = SharedFile::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        *self.shm.lock().unwrap_or_else(PoisonError::into_inner) = Some(file);
        self.ensure_thread()?;
        tracing::info!(path = %path.display(), "automates' pictures shared");
        Ok(path)
    }

    /// Starts `vma-pictures` if it does not run yet.
    fn ensure_thread(self: &Arc<Self>) -> Result<(), String> {
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if thread.is_none() {
            let me = Arc::clone(self);
            *thread = Some(
                std::thread::Builder::new()
                    .name("vma-pictures".into())
                    .spawn(move || me.run())
                    .map_err(|e| e.to_string())?,
            );
        }
        Ok(())
    }

    /// The web controller's thumbnails come from here while a page wants them.
    pub(crate) fn serve_web(me: &Arc<Self>, images: Arc<crate::web_state::Images>) {
        let weak = Arc::downgrade(me);
        images.on_demand(move |on| {
            if let Some(me) = weak.upgrade() {
                me.web_demand(on);
            }
        });
        *me.web.lock().unwrap_or_else(PoisonError::into_inner) = Some(images);
    }

    fn web_demand(self: &Arc<Self>, on: bool) {
        if on && let Err(e) = self.ensure_thread() {
            tracing::warn!(error = %e, "web controller's pictures not started");
            return;
        }
        let mut wanted = self.wanted.lock().unwrap_or_else(PoisonError::into_inner);
        wanted.retain(|(c, _)| *c != WEB);
        if on {
            wanted.push((WEB, crate::web_state::WEB_FPS));
        }
        self.source
            .set_fps(wanted.iter().map(|(_, f)| *f).max().unwrap_or(0));
    }

    fn run(&self) {
        let mut number = 0u64;
        let mut cells: Vec<(u32, u32, [u8; 36])> = Vec::with_capacity(PLUGIN_CELLS);
        let mut pixels: Vec<u8> = Vec::with_capacity(PLUGIN_CELLS * CELL_BYTES);
        while !self.stop.load(Ordering::Relaxed) {
            cells.clear();
            pixels.clear();
            let state = self.state.load();
            let frame = self
                .source
                .next(Duration::from_millis(200), &mut |input, px| {
                    let (id, position, key) = match input {
                        None => (u32::MAX, 0, [0u8; 36]),
                        Some(input) => {
                            let found = state.inputs.iter().position(|i| i.id == input);
                            let mut key = [0u8; 36];
                            if let Some(i) = found.and_then(|n| state.inputs.get(n)) {
                                for (k, b) in key.iter_mut().zip(i.key.to_string().bytes()) {
                                    *k = b;
                                }
                            }
                            (input.0, found.map_or(0, |n| n as u32 + 1), key)
                        }
                    };
                    cells.push((id, position, key));
                    pixels.extend_from_slice(px);
                });
            if let Some(frame) = frame {
                number += 1;
                if let Some(file) = self
                    .shm
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_mut()
                {
                    file.write(number, frame, &cells, &pixels);
                }
                let web = self
                    .web
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if let Some(images) = web.filter(|i| i.wanting() > 0) {
                    images.publish(jpegs(&cells, &pixels));
                }
            }
        }
    }
}

/// The thumbnails of a reading in JPEG: the Program and each input by its number.
fn jpegs(cells: &[(u32, u32, [u8; 36])], pixels: &[u8]) -> crate::web_state::Pictures {
    let mut out = crate::web_state::Pictures::default();
    let mut rgb = Vec::with_capacity((WIDTH * HEIGHT * 3) as usize);
    for (n, (id, position, _)) in cells.iter().enumerate() {
        let Some(cell) = pixels.get(n * CELL_BYTES..(n + 1) * CELL_BYTES) else {
            continue;
        };
        rgb.clear();
        for [r, g, b, _] in cell.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[*r, *g, *b]);
        }
        let mut jpeg = Vec::with_capacity(16 * 1024);
        let coded = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
            .encode(&rgb, WIDTH, HEIGHT, image::ExtendedColorType::Rgb8);
        if coded.is_err() {
            continue;
        }
        if *id == u32::MAX {
            out.program = Some(jpeg);
        } else if *position > 0 {
            out.inputs.insert(*position, jpeg);
        }
    }
    out
}

impl Pictures {
    /// Stops the engine's readings (the API closes: its connections are cut without leaving)
    /// and `vma-pictures`, and waits for it (within 200 ms; the file goes with it).
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.source.set_fps(0);
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread
            && thread.join().is_err()
        {
            tracing::error!("vma-pictures panicked");
        }
    }
}

/// A cell of a reading, as [`read_latest`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedCell {
    /// `u32::MAX`: the Program.
    pub input: u32,
    /// Its number (1 = first input); 0: the Program.
    pub number: u32,
    pub key: String,
    pub pixels: Vec<u8>,
}

/// Reads the latest reading of a file written as above (tests, and the reference for
/// plugins): its master frame index and its cells; `None` if there is none yet, or if it was
/// being rewritten (read again).
pub fn read_latest(path: &Path) -> std::io::Result<Option<(u64, Vec<SharedCell>)>> {
    let bytes = std::fs::read(path)?;
    let u32_at = |at: usize| {
        bytes
            .get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map_or(0, u32::from_le_bytes)
    };
    let u64_at = |at: usize| {
        bytes
            .get(at..at + 8)
            .and_then(|b| b.try_into().ok())
            .map_or(0, u64::from_le_bytes)
    };
    if bytes.get(..8) != Some(MAGIC.as_slice()) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let published = u64_at(PUBLISHED);
    if published == 0 {
        return Ok(None);
    }
    let bank = HEADER_BYTES + ((published - 1) % 2) as usize * BANK_BYTES;
    let frame = u64_at(bank);
    let count = u32_at(bank + 8) as usize;
    let mut cells = Vec::with_capacity(count);
    for n in 0..count {
        let at = bank + 16 + n * CELL_ENTRY_BYTES;
        let key = bytes
            .get(at + 8..at + 44)
            .map(|k| String::from_utf8_lossy(k).trim_end_matches('\0').to_owned())
            .unwrap_or_default();
        let start = bank + PIXELS_OFFSET + n * CELL_BYTES;
        let pixels = bytes
            .get(start..start + CELL_BYTES)
            .unwrap_or_default()
            .to_vec();
        cells.push(SharedCell {
            input: u32_at(at),
            number: u32_at(at + 4),
            key,
            pixels,
        });
    }
    // After the copy: had the writer started on that bank again, the copy may be torn.
    let mut header = [0u8; HEADER_BYTES];
    std::io::Read::read_exact(&mut std::fs::File::open(path)?, &mut header)?;
    let writing = header
        .get(WRITING..WRITING + 8)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u64::from_le_bytes);
    if writing >= published + 2 {
        return Ok(None);
    }
    Ok(Some((frame, cells)))
}
