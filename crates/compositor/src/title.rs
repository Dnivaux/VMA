//! Native titles on the GPU (ADR 0021 § 4). A [`TitleRenderer`] holds what every title
//! shares: the pipeline, the glyph atlas (`R8Unorm`) and the image atlas (`Rgba8Unorm`), both
//! 2048 × 2048. A [`TitleLayer`] is one title: its instances (rewritten only when its layout
//! changes) and its per-picture uniforms (animations, clocks). [`Source::Title`] draws it
//! into a layer in one instanced pass: nothing is allocated per picture.
//!
//! [`Source::Title`]: crate::Source::Title

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use vma_core::Resolution;

use crate::mixer::INTERNAL_FORMAT;

/// Side of both atlases, in texels (as `vma_titles::ATLAS_SIZE`).
pub const TITLE_ATLAS_SIZE: u32 = 2048;

/// Instances of one title, at most.
pub const MAX_TITLE_INSTANCES: usize = 4096;

/// Animation groups of a title.
pub const TITLE_GROUPS: usize = 16;

/// Clocks a title shows, at most.
pub const TITLE_CLOCKS: usize = 32;

/// Glyph sets of the clocks (font and size), each 0–9, `:` and `.`.
pub const DIGIT_SETS: usize = 4;
pub const DIGITS_PER_SET: usize = 12;

/// What an instance draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum InstanceKind {
    Rect = 0,
    Glyph = 1,
    Image = 2,
    ClockDigit = 3,
}

/// Which digit of a clock a cell shows (shader `clock_digit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DigitRole {
    TotalMinutesHundreds = 0,
    TotalMinutesTens = 1,
    TotalMinutesUnits = 2,
    MinuteTens = 3,
    MinuteUnits = 4,
    HourTens = 5,
    HourUnits = 6,
    SecondTens = 7,
    SecondUnits = 8,
    Tenths = 9,
    Hundredths = 10,
}

/// The flag of a digit cell left blank when it is a leading zero.
pub const BLANK_LEADING_ZERO: u32 = 0x40;

/// One quad of a title (matches `Instance` in `title.wgsl`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct TitleInstance {
    /// x, y, w, h in pixels of the layer; a clock digit: the cell's left, the baseline, the
    /// cell's width.
    pub rect: [f32; 4],
    /// Glyph or image: atlas x, y, w, h (texels); rectangle: its outline colour.
    pub uv: [f32; 4],
    /// R'G'B' and alpha, straight, 0–1.
    pub colour: [f32; 4],
    /// Gradient end colour.
    pub colour2: [f32; 4],
    /// Rectangle: radius, outline width, gradient (0 none, 1 down, 2 right).
    pub params: [f32; 4],
    /// Kind, group, clock, digit (`set << 8 | role | flags`).
    pub ids: [u32; 4],
}

impl TitleInstance {
    /// A rectangle, rounded by `radius`.
    pub fn rect(rect: [f32; 4], colour: [f32; 4], radius: f32, group: u32) -> Self {
        Self {
            rect,
            uv: [0.0; 4],
            colour,
            colour2: colour,
            params: [radius, 0.0, 0.0, 0.0],
            ids: [InstanceKind::Rect as u32, group, 0, 0],
        }
    }

    /// A glyph of the atlas at `rect` (its size in pixels is its size in texels).
    pub fn glyph(rect: [f32; 4], atlas: [f32; 4], colour: [f32; 4], group: u32) -> Self {
        Self {
            rect,
            uv: atlas,
            colour,
            colour2: colour,
            params: [0.0; 4],
            ids: [InstanceKind::Glyph as u32, group, 0, 0],
        }
    }

    /// A picture of the image atlas, `opacity` 0–1.
    pub fn image(rect: [f32; 4], atlas: [f32; 4], opacity: f32, group: u32) -> Self {
        Self {
            rect,
            uv: atlas,
            colour: [1.0, 1.0, 1.0, opacity],
            colour2: [0.0; 4],
            params: [0.0; 4],
            ids: [InstanceKind::Image as u32, group, 0, 0],
        }
    }

    /// One digit of clock `clock`: the cell starting at `left`, `width` wide, on `baseline`,
    /// glyphs of digit set `set`.
    #[allow(clippy::too_many_arguments)]
    pub fn clock_digit(
        left: f32,
        baseline: f32,
        width: f32,
        clock: u32,
        set: u32,
        role: DigitRole,
        blank_leading_zero: bool,
        colour: [f32; 4],
        group: u32,
    ) -> Self {
        let flags = if blank_leading_zero {
            BLANK_LEADING_ZERO
        } else {
            0
        };
        Self {
            rect: [left, baseline, width, 0.0],
            uv: [0.0; 4],
            colour,
            colour2: colour,
            params: [0.0; 4],
            ids: [
                InstanceKind::ClockDigit as u32,
                group,
                clock,
                (set << 8) | role as u32 | flags,
            ],
        }
    }
}

/// The animation of a group at a picture (matches `Group` in `title.wgsl`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GroupUniform {
    /// Opacity, offset x, offset y (pixels), wipe progress (1: whole).
    pub a: [f32; 4],
    /// Wipe from: 0 left, 1 right, 2 top, 3 bottom.
    pub b: [f32; 4],
    /// The group's box (x, y, w, h).
    pub bbox: [f32; 4],
}

impl GroupUniform {
    /// Shown whole, still.
    pub const SHOWN: Self = Self {
        a: [1.0, 0.0, 0.0, 1.0],
        b: [0.0; 4],
        bbox: [0.0; 4],
    };
}

/// Where a wipe starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WipeFrom {
    Left = 0,
    Right = 1,
    Top = 2,
    Bottom = 3,
}

/// A title at one picture: its groups and clocks, the glyphs of its clocks' digits.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct TitleFrame {
    target: [f32; 4],
    pub groups: [GroupUniform; TITLE_GROUPS],
    /// Milliseconds, four per row.
    clocks: [[u32; 4]; TITLE_CLOCKS / 4],
    /// Per set, 0–9, `:`, `.`: atlas x, y, w, h.
    pub digit_uv: [[f32; 4]; DIGIT_SETS * DIGITS_PER_SET],
    /// Left and top bearing (pixels), advance.
    pub digit_bearing: [[f32; 4]; DIGIT_SETS * DIGITS_PER_SET],
}

impl Default for TitleFrame {
    fn default() -> Self {
        let mut frame = Self::zeroed();
        frame.groups = [GroupUniform::SHOWN; TITLE_GROUPS];
        frame
    }
}

impl TitleFrame {
    /// Clock `n` shows `ms` milliseconds.
    pub fn set_clock(&mut self, n: usize, ms: u32) {
        if let Some(cell) = self
            .clocks
            .get_mut(n / 4)
            .and_then(|row| row.get_mut(n % 4))
        {
            *cell = ms;
        }
    }

    /// Group `n`: its opacity and offset; the rest unchanged.
    pub fn set_group(&mut self, n: usize, opacity: f32, offset: [f32; 2]) {
        if let Some(g) = self.groups.get_mut(n) {
            g.a[0] = opacity;
            g.a[1] = offset[0];
            g.a[2] = offset[1];
        }
    }

    /// Group `n` wiped in from `from` over its box `bbox`, `progress` 0–1 (1: whole).
    pub fn set_wipe(&mut self, n: usize, progress: f32, from: WipeFrom, bbox: [f32; 4]) {
        if let Some(g) = self.groups.get_mut(n) {
            g.a[3] = progress;
            g.b[0] = from as u32 as f32;
            g.bbox = bbox;
        }
    }
}

/// What every title shares (one per device).
#[derive(Debug, Clone)]
pub struct TitleRenderer {
    inner: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    glyphs: wgpu::Texture,
    glyph_view: wgpu::TextureView,
    images: wgpu::Texture,
    image_view: wgpu::TextureView,
}

impl TitleRenderer {
    pub fn new(device: &wgpu::Device) -> Self {
        let atlas = |label: &str, format: wgpu::TextureFormat| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: TITLE_ATLAS_SIZE,
                    height: TITLE_ATLAS_SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let glyphs = atlas("title.glyphs", wgpu::TextureFormat::R8Unorm);
        let images = atlas("title.images", wgpu::TextureFormat::Rgba8Unorm);
        let glyph_view = glyphs.create_view(&wgpu::TextureViewDescriptor::default());
        let image_view = images.create_view(&wgpu::TextureViewDescriptor::default());
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("title.layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture(2),
                texture(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("title.sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("title"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/title.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("title"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("title"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: INTERNAL_FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            inner: Arc::new(Shared {
                pipeline,
                layout,
                sampler,
                glyphs,
                glyph_view,
                images,
                image_view,
            }),
        }
    }

    /// Copies a rectangle of the glyph atlas (`pixels`: the whole atlas, row by row).
    pub fn upload_glyphs(&self, queue: &wgpu::Queue, pixels: &[u8], rect: [u32; 4]) {
        upload(queue, &self.inner.glyphs, pixels, 1, rect);
    }

    /// Copies a rectangle of the image atlas (`pixels`: the whole atlas, RGBA, straight alpha).
    pub fn upload_images(&self, queue: &wgpu::Queue, pixels: &[u8], rect: [u32; 4]) {
        upload(queue, &self.inner.images, pixels, 4, rect);
    }
}

/// `rect` (x, y, w, h) of a whole atlas `pixels` into `texture`.
fn upload(queue: &wgpu::Queue, texture: &wgpu::Texture, pixels: &[u8], texel: u32, rect: [u32; 4]) {
    let [x, y, w, h] = rect;
    if w == 0 || h == 0 || x + w > TITLE_ATLAS_SIZE || y + h > TITLE_ATLAS_SIZE {
        return;
    }
    let row = TITLE_ATLAS_SIZE * texel;
    let start = (y * row + x * texel) as usize;
    if pixels.len() < (TITLE_ATLAS_SIZE * row) as usize {
        return;
    }
    let Some(data) = pixels.get(start..) else {
        return;
    };
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x, y, z: 0 },
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(row),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

/// One title on the GPU: its instances and per-picture uniforms.
#[derive(Debug)]
pub struct TitleLayer {
    renderer: TitleRenderer,
    uniforms: wgpu::Buffer,
    instances: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    count: u32,
    resolution: Resolution,
}

impl TitleLayer {
    /// A title for layers of `resolution`, empty until [`TitleLayer::set_instances`].
    pub fn new(device: &wgpu::Device, renderer: &TitleRenderer, resolution: Resolution) -> Self {
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("title.frame"),
            size: std::mem::size_of::<TitleFrame>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("title.instances"),
            size: (MAX_TITLE_INSTANCES * std::mem::size_of::<TitleInstance>())
                as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shared = &renderer.inner;
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("title.bg"),
            layout: &shared.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: instances.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&shared.glyph_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&shared.image_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&shared.sampler),
                },
            ],
        });
        Self {
            renderer: renderer.clone(),
            uniforms,
            instances,
            bind_group,
            count: 0,
            resolution,
        }
    }

    /// Its quads (a new layout); beyond [`MAX_TITLE_INSTANCES`], the rest is not drawn.
    pub fn set_instances(&mut self, queue: &wgpu::Queue, instances: &[TitleInstance]) {
        let kept = instances.get(..MAX_TITLE_INSTANCES).unwrap_or(instances);
        if !kept.is_empty() {
            queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(kept));
        }
        self.count = u32::try_from(kept.len()).unwrap_or(0);
    }

    /// Its animations and clocks at the next picture.
    pub fn set_frame(&self, queue: &wgpu::Queue, frame: &TitleFrame) {
        let mut frame = *frame;
        frame.target = [
            self.resolution.width() as f32,
            self.resolution.height() as f32,
            0.0,
            0.0,
        ];
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&frame));
    }

    /// Draws the title into `layer` (cleared to transparent first).
    pub(crate) fn encode_layer(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        layer: &wgpu::TextureView,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("title"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: layer,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if self.count == 0 {
            return;
        }
        pass.set_pipeline(&self.renderer.inner.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..6, 0..self.count);
    }
}
