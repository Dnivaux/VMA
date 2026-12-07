//! Native titles between the state and the GPU (Phase 8A step 4c, ADR 0021 § 3–4).
//!
//! - `vma-control` gives each title input a [`TitleSlot`]: its GPU layer (created there, never
//!   on the render thread), what its layout prepared, its clocks and animation. The slot goes
//!   to the render thread through the source table, in the usual order; on every change of
//!   the state `vma-control` publishes the title's timing in it, and hands a new layout to
//!   `vma-title-layout` when its template or values change.
//! - `vma-title-layout` reads the template (built in, or a file: reading files is allowed
//!   there), lays it out (`vma_titles::build`), copies the atlases' new pixels and the quads
//!   through the shared queue, and publishes the result.
//! - The render thread computes each title's groups and clocks at each picture's time
//!   ([`TitleSlot::frame`]) and draws it: no allocation, no wait.
//!
//! A slot leaving the source table goes back to `vma-control`, where its GPU objects are
//! freed.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, TrySendError};
use vma_compositor::title::{GroupUniform, TITLE_CLOCKS, TITLE_TICKERS, TitleFrame};
use vma_compositor::{TitleLayer, TitleRenderer};
use vma_core::Resolution;
use vma_titles::template::MAX_GROUPS;
use vma_titles::{
    AnimationPlan, Atlas, Atlases, DigitSet, Fonts, ImageAtlas, Phase, Template, Ticker, Values,
    group_states,
};

use crate::title::{
    ClockState, TitleAnimation, TitleMotion, TitlePosition, TitleState, TitleTemplate,
};

/// Layouts waiting for `vma-title-layout`, at most.
const LAYOUT_CAPACITY: usize = 256;

/// What a layout prepared for the render thread, and what the UI shows of the title.
#[derive(Debug, Clone, Default)]
pub struct Prepared {
    /// The template's name and fields (for the title's settings).
    pub name: String,
    pub fields: Vec<vma_titles::template::FieldSpec>,
    /// The template's canvas (the unit of a title's position).
    pub canvas: [f32; 2],
    /// The clocks the template shows, in order.
    pub clocks: Vec<u8>,
    pub group_boxes: [[f32; 4]; MAX_GROUPS],
    pub digit_sets: Vec<DigitSet>,
    pub plan: AnimationPlan,
    /// Canvas pixels to layer pixels.
    pub scale: [f32; 2],
    pub tickers: Vec<Ticker>,
    /// What could not be drawn (the template unreadable, a colour, an image): logged and
    /// shown in the title's settings.
    pub problems: Vec<String>,
    /// The show's data the template names (`home.score`…): `vma-control` hands their values
    /// with the next layout (Phase 8B).
    pub data: Vec<String>,
    /// It shows the show's clocks (the match clock, the suspensions).
    pub match_clocks: bool,
}

/// A title's clocks and animation, as `vma-control` publishes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitleTiming {
    /// The title's 32, then the show's 16 (Phase 8B).
    pub clocks: [ClockState; TITLE_CLOCKS],
    pub animation: Option<TitleAnimation>,
    pub ticker_since_ns: Option<u64>,
}

impl Default for TitleTiming {
    fn default() -> Self {
        Self {
            clocks: [ClockState::default(); TITLE_CLOCKS],
            animation: None,
            ticker_since_ns: None,
        }
    }
}

impl TitleTiming {
    fn of(state: &TitleState, sport: &crate::sport::SportState, match_clocks: bool) -> Self {
        let mut timing = Self {
            animation: state.animation,
            ticker_since_ns: state.ticker_since_ns,
            ..Self::default()
        };
        for (n, c) in &state.clocks {
            if let Some(slot) = timing.clocks.get_mut(usize::from(*n)) {
                *slot = *c;
            }
        }
        if match_clocks {
            let from = usize::from(vma_titles::template::MATCH_CLOCK_SLOT);
            for (slot, c) in timing
                .clocks
                .iter_mut()
                .skip(from)
                .zip(sport.clocks(state.subject.as_ref()))
            {
                *slot = c;
            }
        }
        timing
    }
}

/// One title: shared by `vma-control`, `vma-title-layout` and the render thread.
#[derive(Debug)]
pub struct TitleSlot {
    pub(crate) layer: TitleLayer,
    prepared: Arc<ArcSwap<Prepared>>,
    timing: ArcSwap<TitleTiming>,
}

impl TitleSlot {
    /// The title at `at_ns` (stream clock): its groups, clocks and digit glyphs.
    pub(crate) fn frame(&self, at_ns: u64) -> TitleFrame {
        let prepared = self.prepared.load();
        let timing = self.timing.load();
        let mut frame = TitleFrame::default();
        for (k, set) in prepared.digit_sets.iter().enumerate().take(4) {
            for d in 0..12 {
                let at = k * 12 + d;
                if let (Some(uv), Some(b), Some(src_uv), Some(src_b)) = (
                    frame.digit_uv.get_mut(at),
                    frame.digit_bearing.get_mut(at),
                    set.uv.get(d),
                    set.bearing.get(d),
                ) {
                    *uv = *src_uv;
                    *b = *src_b;
                }
            }
        }
        for (n, clock) in timing.clocks.iter().enumerate() {
            frame.set_clock(n, clock.value_ms(at_ns));
        }
        let elapsed = at_ns.saturating_sub(timing.ticker_since_ns.unwrap_or(0));
        for (n, t) in prepared.tickers.iter().enumerate().take(TITLE_TICKERS) {
            frame.set_ticker(n, t.area, t.shift(elapsed));
        }
        let phase = match timing.animation {
            None => Phase::Shown,
            Some(a) => {
                let ms = at_ns.saturating_sub(a.since_ns) as f32 / 1_000_000.0;
                match a.motion {
                    TitleMotion::In if ms < prepared.plan.entry_ms as f32 => Phase::Entering { ms },
                    TitleMotion::In => Phase::Shown,
                    TitleMotion::Out if ms < prepared.plan.exit_ms as f32 => Phase::Leaving { ms },
                    TitleMotion::Out => Phase::Hidden,
                }
            }
        };
        let states = group_states(&prepared.plan, prepared.scale, phase);
        for ((g, s), bbox) in frame
            .groups
            .iter_mut()
            .zip(states)
            .zip(prepared.group_boxes)
        {
            *g = GroupUniform {
                a: [s.opacity, s.offset[0], s.offset[1], s.wipe],
                b: [s.wipe_from as u32 as f32, 0.0, 0.0, 0.0],
                bbox,
            };
        }
        frame
    }
}

/// A title to lay out.
#[derive(Debug)]
pub(crate) struct LayoutJob {
    slot: Arc<TitleSlot>,
    template: TitleTemplate,
    fields: BTreeMap<String, String>,
    position: TitlePosition,
    hidden: Vec<String>,
    data: BTreeMap<String, String>,
    /// The data names `data` was taken for (a template naming others is not drawn yet: its
    /// names go back to `vma-control`, which hands their values).
    data_for: Vec<String>,
}

/// The show's data handed with a layout.
struct ShowData<'a>(&'a BTreeMap<String, String>);

impl vma_titles::Data for ShowData<'_> {
    fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

/// What each title's last layout prepared, by input: the UI reads its fields and problems.
#[derive(Debug, Clone, Default)]
pub struct TitleReports {
    map: Arc<ArcSwap<BTreeMap<vma_core::InputId, Arc<ArcSwap<Prepared>>>>>,
}

impl TitleReports {
    /// What the last layout of `input` prepared (`None`: not a title, or not laid out yet).
    pub fn get(&self, input: vma_core::InputId) -> Option<Arc<Prepared>> {
        self.map.load().get(&input).map(|p| p.load_full())
    }
}

/// What `vma-control` needs to give titles their slots.
#[derive(Debug, Clone)]
pub struct TitleFactory {
    device: wgpu::Device,
    renderer: TitleRenderer,
    resolution: Resolution,
    jobs: Sender<LayoutJob>,
}

impl TitleFactory {
    fn slot(&self) -> Arc<TitleSlot> {
        Arc::new(TitleSlot {
            layer: TitleLayer::new(&self.device, &self.renderer, self.resolution),
            prepared: Arc::new(ArcSwap::from_pointee(Prepared::default())),
            timing: ArcSwap::from_pointee(TitleTiming::default()),
        })
    }
}

/// Starts `vma-title-layout`; it ends when every [`TitleFactory`] is dropped.
pub fn spawn_layout(
    device: &wgpu::Device,
    queue: wgpu::Queue,
    resolution: Resolution,
) -> std::io::Result<(TitleFactory, std::thread::JoinHandle<()>)> {
    let renderer = TitleRenderer::new(device);
    let (jobs, rx) = crossbeam_channel::bounded(LAYOUT_CAPACITY);
    let worker = LayoutWorker {
        queue,
        renderer: renderer.clone(),
        resolution,
        fonts: Fonts::builtin(),
        glyphs: Atlas::new(),
        images: ImageAtlas::new(),
        templates: HashMap::new(),
        last: Vec::new(),
    };
    let thread = std::thread::Builder::new()
        .name("vma-title-layout".into())
        .spawn(move || worker.run(rx))?;
    Ok((
        TitleFactory {
            device: device.clone(),
            renderer,
            resolution,
            jobs,
        },
        thread,
    ))
}

/// A template read, and when its file was (to read it again when it changes).
struct Cached {
    template: Result<Arc<Template>, String>,
    modified: Option<SystemTime>,
}

struct LayoutWorker {
    queue: wgpu::Queue,
    renderer: TitleRenderer,
    resolution: Resolution,
    fonts: Fonts,
    glyphs: Atlas,
    images: ImageAtlas,
    templates: HashMap<TitleTemplate, Cached>,
    /// The last layout of each live title: laid out again when the atlases are cleared.
    last: Vec<LayoutJob>,
}

impl LayoutWorker {
    fn run(mut self, rx: Receiver<LayoutJob>) {
        while let Ok(first) = rx.recv() {
            // The newest layout of each title only.
            let mut batch = vec![first];
            while let Ok(job) = rx.try_recv() {
                batch.retain(|j| !Arc::ptr_eq(&j.slot, &job.slot));
                batch.push(job);
            }
            for job in batch {
                self.lay_out(job);
            }
        }
        tracing::info!("title layout thread stopped");
    }

    fn lay_out(&mut self, job: LayoutJob) {
        // Titles gone (only this thread holds their slot) are forgotten.
        self.last
            .retain(|j| Arc::strong_count(&j.slot) > 1 && !Arc::ptr_eq(&j.slot, &job.slot));
        if !self.draw(&job) {
            // The glyph atlas is full: emptied, and every title laid out again.
            tracing::info!(
                titles = self.last.len() + 1,
                "glyph atlas full: emptied, titles laid out again"
            );
            self.glyphs.clear();
            self.images.clear();
            let jobs = std::mem::take(&mut self.last);
            for j in jobs.iter().chain(std::iter::once(&job)) {
                if !self.draw(j) {
                    tracing::error!("a title does not fit in the glyph atlas alone");
                }
            }
            self.last = jobs;
        }
        self.last.push(job);
    }

    /// Lays `job` out and publishes it; `false` if the glyph atlas is full.
    fn draw(&mut self, job: &LayoutJob) -> bool {
        let template = match self.template(&job.template) {
            Ok(t) => t,
            Err(problem) => {
                job.slot.layer.set_instances(&self.queue, &[]);
                job.slot.prepared.store(Arc::new(Prepared {
                    problems: vec![problem],
                    ..Prepared::default()
                }));
                return true;
            }
        };
        let names = template.data_names();
        if !names.is_empty() && names != job.data_for {
            // Its data first: what it names goes back to `vma-control` (the title keeps what
            // it showed until then).
            let before = job.slot.prepared.load_full();
            job.slot.prepared.store(Arc::new(Prepared {
                name: template.name.clone(),
                fields: template.fields.clone(),
                canvas: template.canvas,
                clocks: clocks_of(&template),
                data: names,
                match_clocks: template.shows_match_clocks(),
                ..(*before).clone()
            }));
            return true;
        }
        let values = Values(job.fields.clone().into_iter().collect());
        let (w, h) = (self.resolution.width(), self.resolution.height());
        let p = job.position;
        let hidden: Vec<&str> = job.hidden.iter().map(String::as_str).collect();
        let data = ShowData(&job.data);
        let placed = template
            .without(&hidden)
            .shown(&|v| values.fill(&template, v, &data))
            .placed([p.x as f32, p.y as f32], f32::from(p.scale_pct) / 100.0);
        let built = vma_titles::build(
            &placed,
            &values,
            &data,
            &self.fonts,
            Atlases {
                glyphs: &mut self.glyphs,
                images: &mut self.images,
            },
            w,
            h,
        );
        let Ok(built) = built else {
            return false;
        };
        // The atlases' new pixels before the quads that use them.
        if let Some(d) = self.glyphs.take_dirty() {
            self.renderer
                .upload_glyphs(&self.queue, self.glyphs.pixels(), [d.x, d.y, d.w, d.h]);
        }
        if let Some(d) = self.images.take_dirty() {
            self.renderer
                .upload_images(&self.queue, self.images.pixels(), [d.x, d.y, d.w, d.h]);
        }
        for problem in &built.problems {
            tracing::warn!(%problem, "title not drawn in full");
        }
        job.slot.layer.set_instances(&self.queue, &built.quads);
        job.slot.prepared.store(Arc::new(Prepared {
            name: template.name.clone(),
            fields: template.fields.clone(),
            canvas: template.canvas,
            clocks: clocks_of(&template),
            group_boxes: built.group_boxes,
            digit_sets: built.digit_sets,
            plan: AnimationPlan::new(&placed),
            scale: [w as f32 / template.canvas[0], h as f32 / template.canvas[1]],
            tickers: built.tickers,
            problems: built.problems,
            data: template.data_names(),
            match_clocks: template.shows_match_clocks(),
        }));
        true
    }

    /// The template of `which`: a built-in one, or a file read again when it changed.
    fn template(&mut self, which: &TitleTemplate) -> Result<Arc<Template>, String> {
        let modified = match which {
            TitleTemplate::File(path) => std::fs::metadata(path).and_then(|m| m.modified()).ok(),
            TitleTemplate::Builtin(_) => None,
        };
        if let Some(cached) = self.templates.get(which)
            && cached.modified == modified
        {
            return cached.template.clone();
        }
        let template = match which {
            TitleTemplate::Builtin(name) => vma_titles::builtin(name)
                .ok_or_else(|| format!("modèle inconnu : {name}"))
                .and_then(|json| Template::parse(json).map_err(|e| e.to_string())),
            TitleTemplate::File(path) => read_template(path),
        }
        .map(Arc::new);
        self.templates.insert(
            which.clone(),
            Cached {
                template: template.clone(),
                modified,
            },
        );
        template
    }
}

/// What the state keeps of a layout's template.
fn template_info(prepared: &Prepared) -> crate::title::TemplateInfo {
    use crate::title::{TitleField, TitleFieldKind};
    use vma_titles::template::FieldKind;
    crate::title::TemplateInfo {
        fields: prepared
            .fields
            .iter()
            .map(|f| TitleField {
                name: f.name.clone(),
                kind: match f.kind {
                    FieldKind::Text => TitleFieldKind::Text,
                    FieldKind::Image => TitleFieldKind::Image,
                    FieldKind::Colour => TitleFieldKind::Colour,
                    FieldKind::Number => TitleFieldKind::Number,
                },
                default: f.default.clone(),
            })
            .collect(),
        clocks: prepared.clocks.clone(),
        data: prepared.data.clone(),
    }
}

/// The clocks `template` shows, each once, in order.
fn clocks_of(template: &Template) -> Vec<u8> {
    let mut clocks = Vec::new();
    for e in &template.elements {
        if let vma_titles::template::Element::Clock(c) = e
            && c.of.is_title()
            && !clocks.contains(&c.clock)
        {
            clocks.push(c.clock);
        }
    }
    clocks
}

fn read_template(path: &PathBuf) -> Result<Template, String> {
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{} : {e}", path.display()))?
        .len();
    if size > 1 << 20 {
        return Err(format!("{} : modèle de plus de 1 Mio", path.display()));
    }
    let json = std::fs::read_to_string(path).map_err(|e| format!("{} : {e}", path.display()))?;
    Template::parse(&json).map_err(|e| format!("{} : {e}", path.display()))
}

/// `vma-control`'s side: a slot per title input, its timing published, its layouts sent.
#[derive(Debug, Default)]
pub(crate) struct TitleSync {
    factory: Option<TitleFactory>,
    reports: TitleReports,
    entries: Vec<TitleEntry>,
    next_serial: u64,
}

#[derive(Debug)]
struct TitleEntry {
    input: vma_core::InputId,
    serial: u64,
    slot: Arc<TitleSlot>,
    timing: TitleTiming,
    /// The template and values last handed to `vma-title-layout`.
    laid_out: Option<Wanted>,
    /// The layout last reported to the state.
    reported: Option<Arc<Prepared>>,
    /// The data names of the layout its last data were taken for.
    data_names: Vec<String>,
    /// Whether the show's clocks were published with its timing.
    match_clocks: bool,
}

/// What a title is laid out from.
type Wanted = (
    TitleTemplate,
    BTreeMap<String, String>,
    TitlePosition,
    Vec<String>,
    BTreeMap<String, String>,
    Vec<String>,
);

impl TitleSync {
    pub(crate) fn set_factory(&mut self, factory: TitleFactory) {
        self.factory = Some(factory);
    }

    /// Follows `state`: slots of new titles made, of removed ones dropped (the render thread
    /// gives its copy back), timings published, layouts sent. Returns each title's slot
    /// and serial, for the source table.
    pub(crate) fn sync(
        &mut self,
        state: &crate::state::State,
    ) -> Vec<(vma_core::InputId, u64, Arc<TitleSlot>)> {
        let Some(factory) = &self.factory else {
            return Vec::new();
        };
        self.entries.retain(|e| {
            state
                .input(e.input)
                .is_some_and(|i| matches!(i.spec, crate::command::InputSpec::Title { .. }))
        });
        for input in &state.inputs {
            let (crate::command::InputSpec::Title { template }, Some(title)) =
                (&input.spec, &input.title)
            else {
                continue;
            };
            let entry = match self.entries.iter().position(|e| e.input == input.id) {
                Some(n) => n,
                None => {
                    self.next_serial += 1;
                    self.entries.push(TitleEntry {
                        input: input.id,
                        serial: self.next_serial,
                        slot: factory.slot(),
                        timing: TitleTiming::default(),
                        laid_out: None,
                        reported: None,
                        data_names: Vec::new(),
                        match_clocks: false,
                    });
                    self.entries.len() - 1
                }
            };
            let Some(entry) = self.entries.get_mut(entry) else {
                continue;
            };
            let prepared = entry.slot.prepared.load_full();
            let timing = TitleTiming::of(title, &state.sport, prepared.match_clocks);
            if timing != entry.timing {
                entry.slot.timing.store(Arc::new(timing));
                entry.timing = timing;
            }
            let data = prepared
                .data
                .iter()
                .filter_map(|n| {
                    state
                        .sport
                        .datum(title.subject.as_ref(), n)
                        .map(|v| (n.clone(), v))
                })
                .collect();
            entry.data_names.clone_from(&prepared.data);
            entry.match_clocks = prepared.match_clocks;
            let wanted: Wanted = (
                template.clone(),
                title.fields.clone(),
                title.position,
                title.hidden.iter().cloned().collect(),
                data,
                prepared.data.clone(),
            );
            if entry.laid_out.as_ref() != Some(&wanted) {
                let job = LayoutJob {
                    slot: Arc::clone(&entry.slot),
                    template: wanted.0.clone(),
                    fields: wanted.1.clone(),
                    position: wanted.2,
                    hidden: wanted.3.clone(),
                    data: wanted.4.clone(),
                    data_for: wanted.5.clone(),
                };
                match factory.jobs.try_send(job) {
                    Ok(()) => entry.laid_out = Some(wanted),
                    // Sent again on the next change of the state.
                    Err(TrySendError::Full(_)) => {
                        tracing::warn!(input = %input.id, "title layouts waiting: full");
                    }
                    Err(TrySendError::Disconnected(_)) => {}
                }
            }
        }
        let same = {
            let map = self.reports.map.load();
            map.len() == self.entries.len()
                && self.entries.iter().all(|e| {
                    map.get(&e.input)
                        .is_some_and(|p| Arc::ptr_eq(p, &e.slot.prepared))
                })
        };
        if !same {
            let map = self
                .entries
                .iter()
                .map(|e| (e.input, Arc::clone(&e.slot.prepared)))
                .collect();
            self.reports.map.store(Arc::new(map));
        }
        self.entries
            .iter()
            .map(|e| (e.input, e.serial, Arc::clone(&e.slot)))
            .collect()
    }

    /// The titles whose template, as their last layout read it, is not yet in the state.
    pub(crate) fn new_templates(&mut self) -> Vec<(vma_core::InputId, crate::title::TemplateInfo)> {
        let mut out = Vec::new();
        for e in &mut self.entries {
            let prepared = e.slot.prepared.load_full();
            if prepared.name.is_empty()
                || e.reported
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(r, &prepared))
            {
                continue;
            }
            out.push((e.input, template_info(&prepared)));
            e.reported = Some(prepared);
        }
        out
    }

    /// Whether a layout names other data, or shows the show's clocks, than when its title was
    /// last followed: [`Self::sync`] again hands their values.
    pub(crate) fn stale(&self) -> bool {
        self.entries.iter().any(|e| {
            let p = e.slot.prepared.load();
            p.data != e.data_names || p.match_clocks != e.match_clocks
        })
    }

    /// The UI's view of each title's layout.
    pub(crate) fn reports(&self) -> TitleReports {
        self.reports.clone()
    }

    /// How long `input`'s exit animation lasts: from its last layout, else (no GPU, not laid
    /// out yet) from its template when it is one of VMA's.
    pub(crate) fn exit_ms(&self, input: vma_core::InputId, template: &TitleTemplate) -> u32 {
        let laid_out = self
            .entries
            .iter()
            .find(|e| e.input == input)
            .map(|e| e.slot.prepared.load())
            .filter(|p| !p.name.is_empty())
            .map(|p| p.plan.exit_ms);
        laid_out.unwrap_or_else(|| match template {
            TitleTemplate::Builtin(name) => vma_titles::builtin(name)
                .and_then(|json| Template::parse(json).ok())
                .map_or(0, |t| AnimationPlan::new(&t).exit_ms),
            TitleTemplate::File(_) => 0,
        })
    }
}
