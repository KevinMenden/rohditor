//! Recording of the passes that prepare the presence textures.

use std::sync::OnceLock;

use rohditor_core::{CancellationToken, OutputGeometry};
use rohditor_detail::{BandBlur, PresenceSizes};
use rohditor_edit::MaskShape;
use rohditor_image::Orientation;
use wgpu::util::BufferInitDescriptor;

use super::{BLUR_BAND_LINES, PresencePlanes, PresenceSource, PresenceViews};
use crate::GpuPreviewError;
use crate::masks::coverage::BandCoverage;
use crate::memory::initialized_buffer;
use crate::preview::processor::{CameraBindings, GpuPreviewProcessor, WORKGROUP_EDGE};
use crate::shaders::color_shader;

/// Rows of the developed frame per submission of a cancellable render.
const DEVELOP_BAND_ROWS: u32 = 128;
/// Workgroup edge of `reduce_haze` in grid cells.
const REDUCE_EDGE: u32 = 4;
/// Workgroup edge of the grid passes in `haze.wgsl`.
const GRID_EDGE: u32 = 8;
const RADIX_ROUNDS: usize = 4;
/// Bytes of `HazeState` in `haze.wgsl`.
const HAZE_STATE_BYTES: usize = 48 + 320 * 16 + 256 * 4;
/// Lines and samples per workgroup of `blur.wgsl`.
const BLUR_LINES: u32 = 64;
const BLUR_CHUNK: u32 = 128;

/// Built for the first recipe that needs them, so an app start does not pay for them.
#[derive(Default)]
pub(super) struct Pipelines {
    reduced: OnceLock<DevelopPipelines>,
    full: OnceLock<DevelopPipelines>,
    haze: OnceLock<HazePipelines>,
    blur: OnceLock<wgpu::ComputePipeline>,
}

/// The passes that develop the frame, for one kind of source.
struct DevelopPipelines {
    reduce_haze: wgpu::ComputePipeline,
    write_luma: wgpu::ComputePipeline,
}

impl DevelopPipelines {
    fn new(device: &wgpu::Device, shader: &'static str) -> Self {
        let module = shader_module(device, "rohditor presence develop shader", shader);
        Self {
            reduce_haze: pipeline(device, &module, None, "reduce_haze"),
            write_luma: pipeline(device, &module, None, "write_presence_luma"),
        }
    }
}

struct HazePipelines {
    layout: wgpu::BindGroupLayout,
    count_bytes: wgpu::ComputePipeline,
    pick_byte: wgpu::ComputePipeline,
    sum_brightest: wgpu::ComputePipeline,
    average_brightest: wgpu::ComputePipeline,
    estimate_transmission: wgpu::ComputePipeline,
    fit_transmission: wgpu::ComputePipeline,
    write_haze_grid: wgpu::ComputePipeline,
}

impl HazePipelines {
    fn new(device: &wgpu::Device) -> Self {
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rohditor haze estimate bindings"),
            entries: &[
                storage(0, true),
                storage(1, false),
                storage(2, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba32Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rohditor haze estimate pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = shader_module(
            device,
            "rohditor haze estimate shader",
            include_str!("haze.wgsl"),
        );
        let pipeline = |entry| pipeline(device, &module, Some(&pipeline_layout), entry);
        Self {
            count_bytes: pipeline("count_bytes"),
            pick_byte: pipeline("pick_byte"),
            sum_brightest: pipeline("sum_brightest"),
            average_brightest: pipeline("average_brightest"),
            estimate_transmission: pipeline("estimate_transmission"),
            fit_transmission: pipeline("fit_transmission"),
            write_haze_grid: pipeline("write_haze_grid"),
            layout,
        }
    }
}

fn shader_module(device: &wgpu::Device, label: &str, source: &'static str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: Option<&wgpu::PipelineLayout>,
    entry_point: &str,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry_point),
        layout,
        module,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn blur_pipeline(device: &wgpu::Device) -> wgpu::ComputePipeline {
    let module = shader_module(
        device,
        "rohditor presence blur shader",
        include_str!("blur.wgsl"),
    );
    pipeline(device, &module, None, "blur_lines")
}

/// Where the masks of the frame get their coverage planes from.
enum FrameCoverage<'a> {
    /// Planes of the whole frame, so that one dispatch can develop it.
    Whole(Option<&'a wgpu::TextureView>),
    /// Planes that are uploaded for a band of rows at a time.
    Bands(&'a mut BandCoverage),
}

/// Records passes into one submission, or, for a cancellable render, submits each unit of work
/// and waits for it.
struct Recorder<'a> {
    processor: &'a GpuPreviewProcessor,
    encoder: wgpu::CommandEncoder,
    /// Set for a cancellable render.
    cancellation: Option<&'a CancellationToken>,
}

impl<'a> Recorder<'a> {
    fn new(processor: &'a GpuPreviewProcessor) -> Self {
        Self {
            processor,
            encoder: new_encoder(&processor.device),
            cancellation: None,
        }
    }

    fn dispatch(
        &mut self,
        pipeline: &wgpu::ComputePipeline,
        groups: &[&wgpu::BindGroup],
        workgroups: (u32, u32),
    ) {
        let mut pass = self
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("rohditor presence pass"),
                timestamp_writes: None,
            });
        pass.set_pipeline(pipeline);
        for (index, group) in groups.iter().enumerate() {
            pass.set_bind_group(index as u32, *group, &[]);
        }
        pass.dispatch_workgroups(workgroups.0, workgroups.1, 1);
    }

    fn submit(&mut self) {
        let encoder = std::mem::replace(&mut self.encoder, new_encoder(&self.processor.device));
        self.processor.queue.submit([encoder.finish()]);
    }

    /// The end of a unit of work that a cancellable render waits for. A pass that read the
    /// resident planes also checks the flag their optics raise.
    fn end_unit(&mut self, camera: Option<&CameraBindings>) -> Result<(), GpuPreviewError> {
        let Some(cancellation) = self.cancellation else {
            return Ok(());
        };
        let Some(camera) = camera else {
            self.submit();
            self.processor.wait_for_queue()?;
            return check_cancel(cancellation);
        };
        self.encoder
            .copy_buffer_to_buffer(&camera.failure, 0, &camera.failure_staging, 0, 4);
        self.submit();
        crate::spatial::reduction::read_failure(
            &self.processor.device,
            &camera.failure_staging,
            cancellation,
        )
    }
}

fn check_cancel(cancellation: &CancellationToken) -> Result<(), GpuPreviewError> {
    if cancellation.is_cancelled() {
        Err(GpuPreviewError::Cancelled)
    } else {
        Ok(())
    }
}

fn new_encoder(device: &wgpu::Device) -> wgpu::CommandEncoder {
    device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("rohditor presence commands"),
    })
}

/// The frame being prepared and what its develop passes bind.
struct Frame<'a> {
    source: PresenceSource<'a>,
    size: (u32, u32),
    sizes: PresenceSizes,
    coverage: FrameCoverage<'a>,
    refined: &'a wgpu::TextureView,
    pipelines: &'a DevelopPipelines,
}

/// Where a develop pass writes its measurement.
#[derive(Clone, Copy)]
enum Measurement<'a> {
    HazeMeans(&'a wgpu::Buffer),
    Luma(&'a wgpu::TextureView),
}

impl GpuPreviewProcessor {
    /// Record and submit every pass for a frame whose coverage planes exist as a whole.
    pub(super) fn record_fit_presence(
        &self,
        source: PresenceSource<'_>,
        planes: &PresencePlanes,
        coverage: Option<&wgpu::TextureView>,
        refined: &wgpu::TextureView,
    ) -> Result<(), GpuPreviewError> {
        let mut recorder = Recorder::new(self);
        self.record(
            &mut recorder,
            source,
            planes,
            FrameCoverage::Whole(coverage),
            refined,
        )?;
        recorder.submit();
        Ok(())
    }

    /// Run every pass band by band; see [`GpuPreviewProcessor::prepare_presence`].
    pub(super) fn record_banded_presence(
        &self,
        source: PresenceSource<'_>,
        planes: &PresencePlanes,
        shapes: &[&MaskShape],
        refined: &wgpu::TextureView,
        cancellation: &CancellationToken,
    ) -> Result<(), GpuPreviewError> {
        check_cancel(cancellation)?;
        let (width, height) = planes.frame;
        // The masks of rows of the developed frame itself, not of the output.
        let geometry =
            OutputGeometry::new(width as usize, height as usize, Orientation::Normal, None)
                .map_err(|error| GpuPreviewError::InvalidInput {
                    reason: error.to_string(),
                })?;
        let mut coverage = BandCoverage::new(
            &self.device,
            shapes,
            planes.frame,
            geometry,
            DEVELOP_BAND_ROWS,
            self.budget,
        )?;
        let mut recorder = Recorder::new(self);
        recorder.cancellation = Some(cancellation);
        self.record(
            &mut recorder,
            source,
            planes,
            FrameCoverage::Bands(&mut coverage),
            refined,
        )
    }

    fn develop_pipelines(&self, source: PresenceSource<'_>) -> &DevelopPipelines {
        let pipelines = &self.presence.pipelines;
        match source {
            PresenceSource::Reduced(_) => pipelines.reduced.get_or_init(|| {
                DevelopPipelines::new(
                    &self.device,
                    color_shader!(
                        "masks/reduced_detail.wgsl",
                        "presence/reduced_source.wgsl",
                        "presence/develop.wgsl"
                    ),
                )
            }),
            PresenceSource::Full(_) => pipelines.full.get_or_init(|| {
                DevelopPipelines::new(
                    &self.device,
                    color_shader!(
                        "spatial/spatial.wgsl",
                        "spatial/detail_planes.wgsl",
                        "spatial/developed_sample.wgsl",
                        "presence/full_source.wgsl",
                        "presence/develop.wgsl",
                    ),
                )
            }),
        }
    }

    /// The sliders in the order they apply, each measured on the result of the ones before:
    /// dehaze, clarity, texture.
    fn record(
        &self,
        recorder: &mut Recorder<'_>,
        source: PresenceSource<'_>,
        planes: &PresencePlanes,
        coverage: FrameCoverage<'_>,
        refined: &wgpu::TextureView,
    ) -> Result<(), GpuPreviewError> {
        let size = planes.frame;
        let mut frame = Frame {
            source,
            size,
            sizes: PresenceSizes::new(size.0 as usize, size.1 as usize),
            coverage,
            refined,
            pipelines: self.develop_pipelines(source),
        };
        let sliders = planes.sliders;
        // What is ready for the next measurement. A texture cannot be read while it is written.
        let mut ready = self.presence.empty.clone();
        let mut applied = 0;
        if sliders.dehaze {
            self.record_haze(recorder, &mut frame, &ready, &planes.views.haze)?;
            ready.haze = planes.views.haze.clone();
            applied |= 1 << 2;
        }
        if sliders.clarity {
            let plane = &planes.views.clarity;
            let luma = Measurement::Luma(plane);
            self.record_develop(recorder, &mut frame, &ready, applied, luma)?;
            self.record_blur(recorder, plane, &planes.scratch, size, frame.sizes.clarity)?;
            ready.clarity = plane.clone();
            applied |= 1 << 1;
        }
        if sliders.texture {
            let plane = &planes.views.texture;
            let luma = Measurement::Luma(plane);
            self.record_develop(recorder, &mut frame, &ready, applied, luma)?;
            self.record_blur(recorder, plane, &planes.scratch, size, frame.sizes.texture)?;
        }
        Ok(())
    }

    /// Develop the frame up to the sliders in `applied` and measure it.
    fn record_develop(
        &self,
        recorder: &mut Recorder<'_>,
        frame: &mut Frame<'_>,
        ready: &PresenceViews,
        applied: u32,
        measurement: Measurement<'_>,
    ) -> Result<(), GpuPreviewError> {
        let device = &self.device;
        let cell = frame.sizes.haze.cell as u32;
        let (pipeline, output) = match measurement {
            Measurement::HazeMeans(buffer) => (
                &frame.pipelines.reduce_haze,
                (12, buffer.as_entire_binding()),
            ),
            Measurement::Luma(view) => (
                &frame.pipelines.write_luma,
                (11, wgpu::BindingResource::TextureView(view)),
            ),
        };
        let coverage_view = match &frame.coverage {
            FrameCoverage::Whole(view) => *view,
            FrameCoverage::Bands(coverage) => coverage.view(),
        };
        let lut = self.lut_view();
        let mut entries = Vec::from(self.color_entries(coverage_view, frame.refined, &lut, ready));
        if let PresenceSource::Reduced(images) = frame.source {
            entries.extend(images.entries(&self.empty_detail));
        }
        let color = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rohditor presence color bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let camera = match frame.source {
            PresenceSource::Full(images) => {
                Some(self.camera_bindings(&pipeline.get_bind_group_layout(2), images))
            }
            PresenceSource::Reduced(_) => None,
        };
        let (width, height) = frame.size;
        let band_rows = match frame.coverage {
            FrameCoverage::Whole(_) => height,
            // Whole cells, so that no cell is split between two bands.
            FrameCoverage::Bands(_) => DEVELOP_BAND_ROWS / cell * cell,
        };
        for first_row in (0..height).step_by(band_rows as usize) {
            let rows = band_rows.min(height - first_row);
            let words = [applied, first_row, rows, cell];
            let parameters = self.uniform("rohditor presence pass parameters", &words);
            let output = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rohditor presence measurement bindings"),
                layout: &pipeline.get_bind_group_layout(1),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: parameters.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: output.0,
                        resource: output.1.clone(),
                    },
                ],
            });
            if let FrameCoverage::Bands(coverage) = &mut frame.coverage {
                coverage.write_rows(&self.queue, &self.parameters, first_row, rows);
            }
            let mut groups = vec![&color, &output];
            groups.extend(camera.as_ref().map(|camera| &camera.group));
            let edge = match measurement {
                Measurement::HazeMeans(_) => cell * REDUCE_EDGE,
                Measurement::Luma(_) => WORKGROUP_EDGE,
            };
            recorder.dispatch(
                pipeline,
                &groups,
                (width.div_ceil(edge), rows.div_ceil(edge)),
            );
            recorder.end_unit(camera.as_ref())?;
        }
        Ok(())
    }

    /// Estimate the haze of the frame into `grid`; see `haze.wgsl`.
    fn record_haze(
        &self,
        recorder: &mut Recorder<'_>,
        frame: &mut Frame<'_>,
        ready: &PresenceViews,
        grid: &wgpu::TextureView,
    ) -> Result<(), GpuPreviewError> {
        let haze = frame.sizes.haze;
        let (width, height) = (haze.width as u32, haze.height as u32);
        let cells = u64::from(width) * u64::from(height);
        let storage = |label| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: cells * 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let means = storage("rohditor haze grid means");
        let work = storage("rohditor haze estimate work");
        self.record_develop(recorder, frame, ready, 0, Measurement::HazeMeans(&means))?;

        let mut state = [0_u32; HAZE_STATE_BYTES / 4];
        state[..3].copy_from_slice(&[width, height, haze.airlight_cells as u32]);
        let state = initialized_buffer(
            &self.device,
            &self.queue,
            &BufferInitDescriptor {
                label: Some("rohditor haze estimate state"),
                contents: bytemuck::cast_slice(&state),
                usage: wgpu::BufferUsages::STORAGE,
            },
        );
        let pipelines =
            (self.presence.pipelines.haze).get_or_init(|| HazePipelines::new(&self.device));
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rohditor haze estimate bindings"),
            layout: &pipelines.layout,
            entries: &[
                entry(0, means.as_entire_binding()),
                entry(1, state.as_entire_binding()),
                entry(2, work.as_entire_binding()),
                entry(3, wgpu::BindingResource::TextureView(grid)),
            ],
        });
        let every_cell = (width.div_ceil(GRID_EDGE), height.div_ceil(GRID_EDGE));
        for _ in 0..RADIX_ROUNDS {
            recorder.dispatch(&pipelines.count_bytes, &[&group], every_cell);
            recorder.dispatch(&pipelines.pick_byte, &[&group], (1, 1));
        }
        recorder.dispatch(
            &pipelines.sum_brightest,
            &[&group],
            (height.div_ceil(16), 1),
        );
        recorder.dispatch(&pipelines.average_brightest, &[&group], (1, 1));
        recorder.dispatch(&pipelines.estimate_transmission, &[&group], every_cell);
        recorder.dispatch(&pipelines.fit_transmission, &[&group], every_cell);
        recorder.dispatch(&pipelines.write_haze_grid, &[&group], every_cell);
        recorder.end_unit(None)
    }

    /// Blur `plane` in place, along its rows and then its columns.
    fn record_blur(
        &self,
        recorder: &mut Recorder<'_>,
        plane: &wgpu::TextureView,
        scratch: &wgpu::TextureView,
        (width, height): (u32, u32),
        blur: BandBlur,
    ) -> Result<(), GpuPreviewError> {
        let pipeline = (self.presence.pipelines.blur).get_or_init(|| blur_pipeline(&self.device));
        let layout = pipeline.get_bind_group_layout(0);
        // Three passes end in the scratch texture; a radius of 0 copies the band back.
        let [first, second, third] = blur.box_radii.map(|radius| radius as u32);
        let radii = [first, second, third, 0];
        for (vertical, length, lines) in [(0, width, height), (1, height, width)] {
            for first_line in (0..lines).step_by(BLUR_BAND_LINES as usize) {
                let count = BLUR_BAND_LINES.min(lines - first_line);
                for (pass, radius) in radii.into_iter().enumerate() {
                    let from_scratch = pass % 2 == 1;
                    let words = [
                        length,
                        first_line,
                        count,
                        radius,
                        vertical,
                        u32::from(from_scratch),
                        0,
                        0,
                    ];
                    let parameters = self.uniform("rohditor presence blur parameters", &words);
                    let (source, target) = if from_scratch {
                        (scratch, plane)
                    } else {
                        (plane, scratch)
                    };
                    let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("rohditor presence blur bindings"),
                        layout: &layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: parameters.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(source),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(target),
                            },
                        ],
                    });
                    recorder.dispatch(
                        pipeline,
                        &[&group],
                        (count.div_ceil(BLUR_LINES), length.div_ceil(BLUR_CHUNK)),
                    );
                }
                recorder.end_unit(None)?;
            }
        }
        Ok(())
    }

    fn uniform(&self, label: &str, words: &[u32]) -> wgpu::Buffer {
        initialized_buffer(
            &self.device,
            &self.queue,
            &BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(words),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        )
    }
}
