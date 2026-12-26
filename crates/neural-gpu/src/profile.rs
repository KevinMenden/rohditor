//! Where the time of a pass goes, per op.
//!
//! With `TIMESTAMP_QUERY` on the device, one ordinary run is recorded with a timestamp at
//! the start and end of every op's compute pass. A Concat has no pass (it is buffer copies,
//! or nothing when its inputs were written in place); it gets the gap between the passes
//! around it. Without timestamps, every op is submitted on its own and timed on the CPU,
//! which adds the submission and wait overhead to each op.

use std::time::Instant;

use rohditor_neural::{NeuralError, TileTensor};

use crate::runner::{Step, WgslRunner};

/// wgpu's limit on queries in one query set.
const MAX_QUERIES: usize = 4096;

/// How a [`Profile`] was measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileMethod {
    /// GPU timestamps around each op, in one submission.
    Timestamps,
    /// One submission per op, timed on the CPU.
    SubmitPerOp,
}

/// The time of one op of the converted graph.
#[derive(Debug, Clone)]
pub struct OpTiming {
    /// `conv`, `max_pool`, `resize`, `concat`, `add`, `relu` or `sigmoid`.
    pub kind: &'static str,
    /// Shapes and attributes, such as `conv 64->32 3x3 dilation 2 at 160x160`.
    pub detail: String,
    pub seconds: f64,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub method: ProfileMethod,
    /// In graph order.
    pub ops: Vec<OpTiming>,
}

impl Profile {
    /// Seconds per op kind, largest first.
    #[must_use]
    pub fn by_kind(&self) -> Vec<(&'static str, f64)> {
        let mut kinds: Vec<(&'static str, f64)> = Vec::new();
        for op in &self.ops {
            match kinds.iter_mut().find(|(kind, _)| *kind == op.kind) {
                Some((_, seconds)) => *seconds += op.seconds,
                None => kinds.push((op.kind, op.seconds)),
            }
        }
        kinds.sort_by(|a, b| b.1.total_cmp(&a.1));
        kinds
    }
}

impl WgslRunner {
    /// Run once on `input` and time every op (see the module documentation for how).
    pub fn profile(&self, input: &TileTensor) -> Result<Profile, NeuralError> {
        let timestamps = self
            .device()
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            && 2 * self.dispatches().len() <= MAX_QUERIES;
        if timestamps {
            self.profile_with_timestamps(input)
        } else {
            self.profile_per_submission(input)
        }
    }

    /// Step indices of the ops that are dispatches.
    fn dispatches(&self) -> Vec<usize> {
        (self.steps.iter().enumerate())
            .filter(|(_, step)| matches!(step, Step::Dispatch(_)))
            .map(|(index, _)| index)
            .collect()
    }

    fn profile_with_timestamps(&self, input: &TileTensor) -> Result<Profile, NeuralError> {
        let device = self.device();
        let dispatches = self.dispatches();
        // Two queries per dispatch, in order; every query gets written.
        let count = 2 * dispatches.len();
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("neural profile"),
            ty: wgpu::QueryType::Timestamp,
            count: count as u32,
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("neural profile timestamps"),
                size: count as u64 * 8,
                usage,
                mapped_at_creation: false,
            })
        };
        let resolved = buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
        let readback = buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);

        let _guard = self.begin(input)?;
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut query = 0;
        for index in 0..self.steps.len() {
            let is_dispatch = matches!(self.steps[index], Step::Dispatch(_));
            self.record(
                index,
                &mut encoder,
                is_dispatch.then_some((&query_set, query)),
            );
            query += 2 * u32::from(is_dispatch);
        }
        self.record_readback(&mut encoder);
        encoder.resolve_query_set(&query_set, 0..count as u32, &resolved, 0);
        encoder.copy_buffer_to_buffer(&resolved, 0, &readback, 0, count as u64 * 8);
        self.queue().submit([encoder.finish()]);
        self.finish()?;

        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|error| NeuralError::Runtime {
                reason: error.to_string(),
            })?;
        let ticks: Vec<u64> =
            {
                let mapped = readback.slice(..).get_mapped_range().map_err(|error| {
                    NeuralError::Runtime {
                        reason: error.to_string(),
                    }
                })?;
                bytemuck::cast_slice(&mapped).to_vec()
            };
        readback.unmap();
        let period = f64::from(self.queue().get_timestamp_period()) * 1e-9;

        // Begin and end of each op in seconds; a Concat spans from the previous pass's end to
        // the next pass's begin.
        let mut passes: Vec<Option<(f64, f64)>> = vec![None; self.steps.len()];
        for (number, &index) in dispatches.iter().enumerate() {
            passes[index] = Some((
                ticks[2 * number] as f64 * period,
                ticks[2 * number + 1] as f64 * period,
            ));
        }
        let ops = passes
            .iter()
            .enumerate()
            .map(|(index, pass)| {
                let seconds = match pass {
                    Some((begin, end)) => end - begin,
                    None => {
                        let before = passes[..index].iter().rev().flatten().next();
                        let after = passes[index + 1..].iter().flatten().next();
                        match (before, after) {
                            (Some((_, end)), Some((begin, _))) => begin - end,
                            _ => 0.0,
                        }
                    }
                };
                OpTiming {
                    kind: self.kinds[index],
                    detail: self.details[index].clone(),
                    seconds: seconds.max(0.0),
                }
            })
            .collect();
        Ok(Profile {
            method: ProfileMethod::Timestamps,
            ops,
        })
    }

    fn profile_per_submission(&self, input: &TileTensor) -> Result<Profile, NeuralError> {
        let device = self.device();
        let wait = || {
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(|error| NeuralError::Runtime {
                    reason: error.to_string(),
                })
        };
        let guard = self.begin(input)?;
        wait()?;
        let mut ops = Vec::with_capacity(self.steps.len());
        for index in 0..self.steps.len() {
            let start = Instant::now();
            let mut encoder = device.create_command_encoder(&Default::default());
            self.record(index, &mut encoder, None);
            self.queue().submit([encoder.finish()]);
            wait()?;
            ops.push(OpTiming {
                kind: self.kinds[index],
                detail: self.details[index].clone(),
                seconds: start.elapsed().as_secs_f64(),
            });
        }
        drop(guard);
        Ok(Profile {
            method: ProfileMethod::SubmitPerOp,
            ops,
        })
    }
}
