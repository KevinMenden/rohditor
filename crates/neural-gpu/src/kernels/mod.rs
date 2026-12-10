//! The compute pipelines and how one graph op becomes one dispatch.
//!
//! Every pipeline is created once per runner. A [`Dispatch`] bundles a pipeline with the
//! bind group of one op (its parameters, inputs, weights and output), built at load, so
//! that a run only records `set_pipeline`, `set_bind_group` and `dispatch_workgroups`.

use wgpu::util::DeviceExt as _;

use crate::graph::{Conv, CoordinateMode, MaxPool, Resize, Tensor};

/// Threads per workgroup of the one-thread-per-element kernels.
const ELEMENTWISE_THREADS: u32 = 256;

/// One shape of the tiled convolution's output tile (see `conv_tiled.wgsl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConvTile {
    /// Output pixels per workgroup.
    pixels: u32,
    /// Output channels per workgroup.
    channels: u32,
    /// Input channels staged per step.
    depth: u32,
    /// Outputs per thread, pixels x channels; multiples of 4.
    per_thread: [u32; 2],
}

impl ConvTile {
    /// 64 pixels x 64 channels, 8 x 8 per thread, 64 threads: the hot path. 8 x 8 needs four
    /// vec4 loads from workgroup memory per 64 FMAs; 4 x 4 (256 threads) needs four per 16
    /// and ran at half the speed on lavapipe. Not tuned on a hardware GPU yet.
    const WIDE: Self = Self {
        pixels: 64,
        channels: 64,
        depth: 16,
        per_thread: [8, 8],
    };
    /// 64 pixels x 16 channels, 4 x 4 per thread, 64 threads: for U²-Net's 16- and 32-channel
    /// layers at full resolution, which a 64-channel tile would mostly waste.
    const NARROW: Self = Self {
        pixels: 64,
        channels: 16,
        depth: 16,
        per_thread: [4, 4],
    };
    const ALL: [Self; 2] = [Self::WIDE, Self::NARROW];

    fn threads(self) -> u32 {
        (self.pixels / self.per_thread[0]) * (self.channels / self.per_thread[1])
    }

    /// `conv_tiled.wgsl` with this tile's constants.
    fn source(self) -> String {
        // The loaders give every thread a fixed pixel and output channel (see conv_tiled.wgsl).
        debug_assert!(
            self.threads().is_multiple_of(self.pixels)
                && self.threads().is_multiple_of(self.channels)
        );
        format!(
            "const BM: u32 = {}u;\nconst BN: u32 = {}u;\nconst BK: u32 = {}u;\n\
             const TM: u32 = {}u;\nconst TN: u32 = {}u;\n{}\n{}",
            self.pixels,
            self.channels,
            self.depth,
            self.per_thread[0],
            self.per_thread[1],
            include_str!("conv_common.wgsl"),
            include_str!("conv_tiled.wgsl")
        )
    }
}

/// The tile (an index in [`ConvTile::ALL`]) for a convolution with `out_channels` outputs, or
/// `None` for the direct kernel.
fn conv_tile(out_channels: u32) -> Option<usize> {
    match out_channels {
        // A 16-channel tile would idle at least 3/4 of its threads.
        0..=4 => None,
        5..=32 => Some(1),
        _ => Some(0),
    }
}

/// A tensor on the GPU: its buffer, its element offset there, and its shape.
#[derive(Clone, Copy)]
pub(crate) struct TensorRef<'a> {
    pub buffer: &'a wgpu::Buffer,
    pub offset: u32,
    pub tensor: &'a Tensor,
}

/// One recorded dispatch of one op.
pub(crate) struct Dispatch {
    pipeline: wgpu::ComputePipeline,
    bind_group: wgpu::BindGroup,
    workgroups: [u32; 3],
}

impl Dispatch {
    pub fn record(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        let [x, y, z] = self.workgroups;
        pass.dispatch_workgroups(x, y, z);
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ConvParams {
    in_channels: u32,
    in_height: u32,
    in_width: u32,
    in_offset: u32,
    out_channels: u32,
    out_height: u32,
    out_width: u32,
    out_offset: u32,
    kernel_height: u32,
    kernel_width: u32,
    dilation_y: u32,
    dilation_x: u32,
    pad_top: u32,
    pad_left: u32,
    flags: u32,
    residual_offset: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MaxPoolParams {
    channels: u32,
    in_height: u32,
    in_width: u32,
    in_offset: u32,
    out_height: u32,
    out_width: u32,
    out_offset: u32,
    kernel_height: u32,
    kernel_width: u32,
    stride_y: u32,
    stride_x: u32,
    pad_top: u32,
    pad_left: u32,
    _padding: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ResizeParams {
    channels: u32,
    in_height: u32,
    in_width: u32,
    in_offset: u32,
    out_height: u32,
    out_width: u32,
    out_offset: u32,
    mode: u32,
    scale_y: f32,
    scale_x: f32,
    _padding: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ElementwiseParams {
    count: u32,
    op: u32,
    a_offset: u32,
    b_offset: u32,
    out_offset: u32,
    _padding: [u32; 3],
}

/// The element-wise ops of `elementwise.wgsl`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Elementwise {
    Add = 0,
    Relu = 1,
    Sigmoid = 2,
}

pub(crate) struct Kernels {
    /// Per [`ConvTile::ALL`].
    conv_tiled: Vec<wgpu::ComputePipeline>,
    conv_direct: wgpu::ComputePipeline,
    max_pool: wgpu::ComputePipeline,
    resize: wgpu::ComputePipeline,
    elementwise: wgpu::ComputePipeline,
}

impl Kernels {
    pub fn new(device: &wgpu::Device) -> Self {
        let pipeline = |label: &str, source: String| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            conv_tiled: ConvTile::ALL
                .iter()
                .map(|tile| pipeline("neural conv", tile.source()))
                .collect(),
            conv_direct: pipeline(
                "neural direct conv",
                format!(
                    "{}\n{}",
                    include_str!("conv_common.wgsl"),
                    include_str!("conv_direct.wgsl")
                ),
            ),
            max_pool: pipeline("neural max pool", include_str!("max_pool.wgsl").to_owned()),
            resize: pipeline("neural resize", include_str!("resize.wgsl").to_owned()),
            elementwise: pipeline(
                "neural elementwise",
                include_str!("elementwise.wgsl").to_owned(),
            ),
        }
    }

    /// `weights` holds the convolution's weights as `[tap][in][out]`, then its bias.
    pub fn conv(
        &self,
        device: &wgpu::Device,
        conv: &Conv,
        input: TensorRef<'_>,
        residual: Option<TensorRef<'_>>,
        weights: &wgpu::Buffer,
        output: TensorRef<'_>,
    ) -> Result<Dispatch, String> {
        let flags = u32::from(conv.relu) | (u32::from(residual.is_some()) << 1);
        let params = ConvParams {
            in_channels: input.tensor.channels(),
            in_height: input.tensor.height(),
            in_width: input.tensor.width(),
            in_offset: input.offset,
            out_channels: output.tensor.channels(),
            out_height: output.tensor.height(),
            out_width: output.tensor.width(),
            out_offset: output.offset,
            kernel_height: conv.kernel[0],
            kernel_width: conv.kernel[1],
            dilation_y: conv.dilation[0],
            dilation_x: conv.dilation[1],
            pad_top: conv.pads[0],
            pad_left: conv.pads[1],
            flags,
            residual_offset: residual.map_or(0, |residual| residual.offset),
        };
        let pixels = output.tensor.height() * output.tensor.width();
        let channels = output.tensor.channels();
        let (pipeline, workgroups) = match conv_tile(channels) {
            Some(index) => {
                let tile = ConvTile::ALL[index];
                let groups = [
                    pixels.div_ceil(tile.pixels),
                    channels.div_ceil(tile.channels),
                ];
                (&self.conv_tiled[index], groups)
            }
            // conv_direct.wgsl: 64 pixels per workgroup.
            None => (&self.conv_direct, [pixels.div_ceil(64), channels]),
        };
        if workgroups[0] > device.limits().max_compute_workgroups_per_dimension {
            return Err(format!(
                "a convolution over {pixels} pixels needs {} workgroups, more than the device allows",
                workgroups[0]
            ));
        }
        // Without a residual, the input is bound in its place; the shader does not read it.
        let residual = residual.unwrap_or(input).buffer;
        let bind_group = bind(
            device,
            pipeline,
            bytemuck::bytes_of(&params),
            &[input.buffer, weights, residual, output.buffer],
        );
        Ok(Dispatch {
            pipeline: pipeline.clone(),
            bind_group,
            workgroups: [workgroups[0], workgroups[1], 1],
        })
    }

    pub fn max_pool(
        &self,
        device: &wgpu::Device,
        pool: &MaxPool,
        input: TensorRef<'_>,
        output: TensorRef<'_>,
    ) -> Dispatch {
        let params = MaxPoolParams {
            channels: output.tensor.channels(),
            in_height: input.tensor.height(),
            in_width: input.tensor.width(),
            in_offset: input.offset,
            out_height: output.tensor.height(),
            out_width: output.tensor.width(),
            out_offset: output.offset,
            kernel_height: pool.kernel[0],
            kernel_width: pool.kernel[1],
            stride_y: pool.stride[0],
            stride_x: pool.stride[1],
            pad_top: pool.pads[0],
            pad_left: pool.pads[1],
            _padding: [0; 3],
        };
        self.per_element(
            device,
            &self.max_pool,
            bytemuck::bytes_of(&params),
            &[input.buffer, output.buffer],
            output.tensor.elements(),
        )
    }

    pub fn resize(
        &self,
        device: &wgpu::Device,
        resize: &Resize,
        input: TensorRef<'_>,
        output: TensorRef<'_>,
    ) -> Dispatch {
        let params = ResizeParams {
            channels: output.tensor.channels(),
            in_height: input.tensor.height(),
            in_width: input.tensor.width(),
            in_offset: input.offset,
            out_height: output.tensor.height(),
            out_width: output.tensor.width(),
            out_offset: output.offset,
            mode: match resize.coordinate_mode {
                CoordinateMode::HalfPixel => 0,
                CoordinateMode::PytorchHalfPixel => 1,
                CoordinateMode::AlignCorners => 2,
                CoordinateMode::Asymmetric => 3,
            },
            scale_y: resize.scale[0],
            scale_x: resize.scale[1],
            _padding: [0; 2],
        };
        self.per_element(
            device,
            &self.resize,
            bytemuck::bytes_of(&params),
            &[input.buffer, output.buffer],
            output.tensor.elements(),
        )
    }

    /// `b` is only read by [`Elementwise::Add`].
    pub fn elementwise(
        &self,
        device: &wgpu::Device,
        op: Elementwise,
        a: TensorRef<'_>,
        b: Option<TensorRef<'_>>,
        output: TensorRef<'_>,
    ) -> Dispatch {
        let b = b.unwrap_or(a);
        let count = output.tensor.elements();
        let params = ElementwiseParams {
            // The graph keeps tensors below 2^32 elements.
            count: count as u32,
            op: op as u32,
            a_offset: a.offset,
            b_offset: b.offset,
            out_offset: output.offset,
            _padding: [0; 3],
        };
        self.per_element(
            device,
            &self.elementwise,
            bytemuck::bytes_of(&params),
            &[a.buffer, b.buffer, output.buffer],
            count,
        )
    }

    /// A one-thread-per-element dispatch. Workgroups beyond the per-dimension limit wrap
    /// into a second dimension; the kernels compute the flat index from both.
    fn per_element(
        &self,
        device: &wgpu::Device,
        pipeline: &wgpu::ComputePipeline,
        params: &[u8],
        buffers: &[&wgpu::Buffer],
        elements: u64,
    ) -> Dispatch {
        let groups = elements.div_ceil(u64::from(ELEMENTWISE_THREADS));
        let max = u64::from(device.limits().max_compute_workgroups_per_dimension);
        let x = groups.min(max);
        // Elements are below 2^32, so both fit in u32.
        let workgroups = [x as u32, groups.div_ceil(x) as u32, 1];
        Dispatch {
            pipeline: pipeline.clone(),
            bind_group: bind(device, pipeline, params, buffers),
            workgroups,
        }
    }
}

/// A bind group of a uniform parameter block (binding 0) and storage buffers (1, 2, ...).
fn bind(
    device: &wgpu::Device,
    pipeline: &wgpu::ComputePipeline,
    params: &[u8],
    buffers: &[&wgpu::Buffer],
) -> wgpu::BindGroup {
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("neural op parameters"),
        contents: params,
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let entries: Vec<wgpu::BindGroupEntry<'_>> = std::iter::once(uniform.as_entire_binding())
        .chain(buffers.iter().map(|buffer| buffer.as_entire_binding()))
        .enumerate()
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding: binding as u32,
            resource,
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("neural op"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    })
}
