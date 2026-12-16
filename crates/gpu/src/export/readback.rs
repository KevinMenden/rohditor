use super::*;

/// What a resident export pass reads back: the quantized display codes of the SDR rendition,
/// or the f32 values of the extended-range (HDR) rendition of a gain-map export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum BandOutput {
    Display(OutputBitDepth),
    /// Linear values in `0..=headroom`, a validated linear headroom.
    Extended {
        headroom: f32,
    },
}

impl BandOutput {
    /// CPU bytes of one read-back sample.
    pub(super) const fn sample_bytes(self) -> u64 {
        match self {
            Self::Display(depth) => (depth.bits() / 8) as u64,
            Self::Extended { .. } => 4,
        }
    }

    /// The largest code the shader quantizes to; unused for the extended rendition.
    const fn maximum(self) -> u32 {
        match self {
            Self::Display(OutputBitDepth::Eight) => 255,
            Self::Display(OutputBitDepth::Sixteen) => 65535,
            Self::Extended { .. } => 0,
        }
    }
}

/// The image of one resident export pass.
pub(super) enum BandImage {
    Display(ExportImage),
    Extended(ExtendedLinearRgbImage<f32>),
}

impl BandImage {
    /// The image of a [`BandOutput::Display`] pass.
    pub(super) fn into_display(self) -> ExportImage {
        match self {
            Self::Display(image) => image,
            Self::Extended(_) => unreachable!("a display pass reads back display codes"),
        }
    }

    /// The image of a [`BandOutput::Extended`] pass.
    pub(super) fn into_extended(self) -> ExtendedLinearRgbImage<f32> {
        match self {
            Self::Extended(image) => image,
            Self::Display(_) => unreachable!("an extended pass reads back f32 values"),
        }
    }
}

/// Read-back samples as they are assembled, one band at a time.
enum Samples {
    Eight(Vec<u8>),
    Sixteen(Vec<u16>),
    Float(Vec<f32>),
}

impl Samples {
    fn with_capacity(output: BandOutput, count: usize) -> Result<Self, GpuPreviewError> {
        fn reserved<T>(count: usize) -> Result<Vec<T>, GpuPreviewError> {
            let mut samples = Vec::new();
            samples.try_reserve_exact(count).map_err(input_error)?;
            Ok(samples)
        }
        Ok(match output {
            BandOutput::Display(OutputBitDepth::Eight) => Self::Eight(reserved(count)?),
            BandOutput::Display(OutputBitDepth::Sixteen) => Self::Sixteen(reserved(count)?),
            BandOutput::Extended { .. } => Self::Float(reserved(count)?),
        })
    }

    /// Append the 32-bit words of one band: integer codes, or the bits of f32 values.
    fn extend(&mut self, words: &[u32]) {
        match self {
            Self::Eight(samples) => samples.extend(words.iter().map(|&word| word as u8)),
            Self::Sixteen(samples) => samples.extend(words.iter().map(|&word| word as u16)),
            Self::Float(samples) => samples.extend(words.iter().map(|&word| f32::from_bits(word))),
        }
    }

    fn into_image(
        self,
        width: usize,
        height: usize,
        color_space: DisplayColorSpace,
        output: BandOutput,
    ) -> Result<BandImage, GpuPreviewError> {
        let stride = width * 3;
        match (self, output) {
            (Self::Eight(samples), _) => {
                DisplayRgbImage::new(width, height, stride, color_space, samples)
                    .map(|image| BandImage::Display(ExportImage::Rgb8(image)))
            }
            (Self::Sixteen(samples), _) => {
                DisplayRgbImage::new(width, height, stride, color_space, samples)
                    .map(|image| BandImage::Display(ExportImage::Rgb16(image)))
            }
            (Self::Float(samples), BandOutput::Extended { headroom }) => {
                ExtendedLinearRgbImage::new(
                    width,
                    height,
                    stride,
                    color_space.primaries,
                    headroom,
                    samples,
                )
                .map(BandImage::Extended)
            }
            (Self::Float(_), BandOutput::Display(_)) => {
                unreachable!("display codes are never read back as f32")
            }
        }
        .map_err(input_error)
    }
}

impl GpuExportProcessor {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn read_bands(
        &self,
        width: usize,
        height: usize,
        depth: OutputBitDepth,
        color_space: DisplayColorSpace,
        dithering: DitherMode,
        cancellation: &CancellationToken,
        output: &wgpu::Buffer,
        staging: &wgpu::Buffer,
        band_parameters: &wgpu::Buffer,
        bindings: &wgpu::BindGroup,
        coverage: &mut BandCoverage,
    ) -> Result<ExportImage, GpuPreviewError> {
        self.read_bands_with_pipeline(
            width,
            height,
            BandOutput::Display(depth),
            color_space,
            dithering,
            cancellation,
            output,
            staging,
            band_parameters,
            &self.pipeline,
            &[(0, bindings)],
            coverage,
        )
        .map(BandImage::into_display)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn read_bands_with_pipeline(
        &self,
        width: usize,
        height: usize,
        band_output: BandOutput,
        color_space: DisplayColorSpace,
        dithering: DitherMode,
        cancellation: &CancellationToken,
        output: &wgpu::Buffer,
        staging: &wgpu::Buffer,
        band_parameters: &wgpu::Buffer,
        pipeline: &wgpu::ComputePipeline,
        bindings: &[(u32, &wgpu::BindGroup)],
        coverage: &mut BandCoverage,
    ) -> Result<BandImage, GpuPreviewError> {
        self.read_bands_with(
            width,
            height,
            band_output,
            color_space,
            cancellation,
            output,
            staging,
            |encoder, first, rows, maximum| {
                let words = [
                    first,
                    rows,
                    maximum,
                    u32::from(dithering == DitherMode::Ordered8x8),
                ];
                self.processor
                    .queue
                    .write_buffer(band_parameters, 0, bytemuck::cast_slice(&words));
                coverage.write_rows(
                    &self.processor.queue,
                    &self.processor.parameters,
                    first,
                    rows,
                );
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("rohditor export color band"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipeline);
                for (index, bindings) in bindings {
                    pass.set_bind_group(*index, *bindings, &[]);
                }
                pass.dispatch_workgroups(
                    (width as u32).div_ceil(WORKGROUP_EDGE),
                    rows.div_ceil(WORKGROUP_EDGE),
                    1,
                );
                Ok(())
            },
        )
    }

    /// Run `record` for each band of output rows to fill `output` with the
    /// band's 32-bit samples (integer codes, or f32 bits for the extended
    /// rendition), read them back through `staging`, and assemble the image.
    /// Only one band is in flight at a time.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn read_bands_with(
        &self,
        width: usize,
        height: usize,
        band_output: BandOutput,
        color_space: DisplayColorSpace,
        cancellation: &CancellationToken,
        output: &wgpu::Buffer,
        staging: &wgpu::Buffer,
        mut record: impl FnMut(&mut wgpu::CommandEncoder, u32, u32, u32) -> Result<(), GpuPreviewError>,
    ) -> Result<BandImage, GpuPreviewError> {
        let count = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| input_error("export sample count overflow"))?;
        let mut samples = Samples::with_capacity(band_output, count)?;
        let maximum = band_output.maximum();
        let device = &self.processor.device;
        let queue = &self.processor.queue;
        for first in (0..height as u32).step_by(BAND_ROWS as usize) {
            check_cancel(cancellation)?;
            let rows = BAND_ROWS.min(height as u32 - first);
            let bytes = width as u64 * u64::from(rows) * 12;
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rohditor export band"),
            });
            record(&mut encoder, first, rows, maximum)?;
            encoder.copy_buffer_to_buffer(output, 0, staging, 0, bytes);
            queue.submit([encoder.finish()]);
            let (sender, receiver) = mpsc::sync_channel(1);
            staging
                .slice(..bytes)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send(result);
                });
            // Only one bounded band is submitted at a time. Poll cooperatively
            // so cancellation does not wait for an entire full-frame dispatch.
            loop {
                device
                    .poll(wgpu::PollType::Poll)
                    .map_err(|error| input_error(format!("{error:?}")))?;
                match receiver.try_recv() {
                    Ok(result) => {
                        result.map_err(input_error)?;
                        break;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err(input_error("export readback disconnected"));
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        if cancellation.is_cancelled() {
                            staging.unmap();
                            return Err(GpuPreviewError::Cancelled);
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            }
            {
                let mapped = staging.slice(..bytes).get_mapped_range()?;
                samples.extend(bytemuck::cast_slice(&mapped));
            }
            staging.unmap();
        }
        check_cancel(cancellation)?;
        samples.into_image(width, height, color_space, band_output)
    }
}
