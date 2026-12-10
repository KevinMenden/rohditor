//! Where every tensor lives on the GPU: buffer planning with liveness-based reuse.
//!
//! Two ideas keep the activations small and the copies few:
//!
//! - **Concatenation in place.** A tensor that feeds exactly one Concat is written by its
//!   producer straight into its channel range of the concatenation's buffer, so the Concat
//!   costs nothing. A tensor stays separate (and the Concat copies it) when it is the network
//!   input or output, is concatenated more than once, or when its producer would read and
//!   write the same buffer (`h = conv(x); cat(conv(h), h)`): wgpu forbids that in one dispatch.
//! - **Reuse.** A *group* is a tensor together with the tensors placed inside it. It lives from
//!   the first write of any member to the last read of any member. Groups whose lifetimes do
//!   not overlap share a buffer; a buffer grows to the largest group it holds.

use crate::graph::{Graph, Op, TensorId};

/// A tensor's place: a buffer and an element offset into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Location {
    pub buffer: usize,
    pub offset: u64,
}

#[derive(Debug)]
pub(crate) struct Plan {
    /// Per tensor.
    pub locations: Vec<Location>,
    /// Per tensor: whether it was written in place into its Concat's buffer, so that the
    /// Concat has nothing to copy for it.
    pub in_place: Vec<bool>,
    /// Buffer sizes in f32 elements.
    pub buffer_sizes: Vec<u64>,
}

impl Plan {
    pub fn new(graph: &Graph) -> Self {
        let parents = concat_parents(graph);
        let groups = Groups::new(graph, parents);
        let (group_buffer, buffer_sizes) = assign_buffers(graph, &groups);
        let locations = (0..graph.tensors.len())
            .map(|tensor| {
                let (root, offset) = groups.root(tensor);
                Location {
                    buffer: group_buffer[root],
                    offset,
                }
            })
            .collect();
        Self {
            locations,
            in_place: groups.parents.iter().map(Option::is_some).collect(),
            buffer_sizes,
        }
    }

    /// Bytes of all activation buffers.
    pub fn bytes(&self) -> u64 {
        self.buffer_sizes.iter().sum::<u64>() * 4
    }
}

/// For each tensor that can be written in place: its Concat's output and its element offset
/// there.
fn concat_parents(graph: &Graph) -> Vec<Option<(TensorId, u64)>> {
    let mut uses_in_concats = vec![0_usize; graph.tensors.len()];
    for op in &graph.ops {
        if let Op::Concat { inputs, .. } = op {
            for &input in inputs {
                uses_in_concats[input] += 1;
            }
        }
    }
    let mut parents = vec![None; graph.tensors.len()];
    for op in &graph.ops {
        if let Op::Concat { inputs, output } = op {
            let mut channel = 0_u64;
            for &input in inputs {
                let tensor = &graph.tensors[input];
                if uses_in_concats[input] == 1 && input != graph.input && input != graph.output {
                    parents[input] = Some((*output, channel * tensor.plane()));
                }
                channel += u64::from(tensor.channels());
            }
        }
    }
    parents
}

/// Tensors grouped by the buffer region they share.
struct Groups {
    parents: Vec<Option<(TensorId, u64)>>,
}

impl Groups {
    /// Drops in-place placements until no op reads and writes the same group.
    fn new(graph: &Graph, parents: Vec<Option<(TensorId, u64)>>) -> Self {
        let mut groups = Self { parents };
        loop {
            let mut changed = false;
            for op in &graph.ops {
                if matches!(op, Op::Concat { .. }) {
                    continue;
                }
                let output = op.output();
                let root = groups.root(output).0;
                if groups.parents[output].is_some()
                    && op
                        .inputs()
                        .iter()
                        .any(|&input| groups.root(input).0 == root)
                {
                    groups.parents[output] = None;
                    changed = true;
                }
            }
            if !changed {
                return groups;
            }
        }
    }

    /// The tensor that owns `tensor`'s buffer region, and `tensor`'s offset in it.
    fn root(&self, mut tensor: TensorId) -> (TensorId, u64) {
        let mut offset = 0;
        while let Some((parent, at)) = self.parents[tensor] {
            offset += at;
            tensor = parent;
        }
        (tensor, offset)
    }
}

/// Buffer index per root tensor (unused entries are 0), and the buffer sizes.
fn assign_buffers(graph: &Graph, groups: &Groups) -> (Vec<usize>, Vec<u64>) {
    let count = graph.tensors.len();
    // Lifetime per root, in op indices, both ends included. The input exists before op 0 and
    // the output is read back after the last op.
    let mut first = vec![usize::MAX; count];
    let mut last = vec![0_usize; count];
    let mut touch = |tensor: TensorId, index: usize| {
        let root = groups.root(tensor).0;
        first[root] = first[root].min(index);
        last[root] = last[root].max(index);
    };
    touch(graph.input, 0);
    for (index, op) in graph.ops.iter().enumerate() {
        touch(op.output(), index);
        for input in op.inputs() {
            touch(input, index);
        }
    }
    touch(graph.output, graph.ops.len());

    let mut roots: Vec<TensorId> = (0..count)
        .filter(|&tensor| groups.parents[tensor].is_none() && first[tensor] != usize::MAX)
        .collect();
    roots.sort_by_key(|&root| first[root]);
    let mut group_buffer = vec![0; count];
    // Per buffer: size in elements, and the last op index of the group it holds.
    let mut buffers: Vec<(u64, usize)> = Vec::new();
    for root in roots {
        let size = graph.tensors[root].elements();
        let free = buffers
            .iter()
            .enumerate()
            .filter(|(_, (_, busy_until))| *busy_until < first[root]);
        // Best fit: the smallest free buffer that is large enough, else the largest free one
        // (which grows), else a new buffer.
        let fitting = free
            .clone()
            .filter(|(_, (capacity, _))| *capacity >= size)
            .min_by_key(|(_, (capacity, _))| *capacity);
        let chosen = fitting
            .or_else(|| free.max_by_key(|(_, (capacity, _))| *capacity))
            .map(|(index, _)| index);
        let index = chosen.unwrap_or_else(|| {
            buffers.push((0, 0));
            buffers.len() - 1
        });
        buffers[index] = (buffers[index].0.max(size), last[root]);
        group_buffer[root] = index;
    }
    (
        group_buffer,
        buffers.into_iter().map(|(size, _)| size).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::graphs::GraphBuilder;

    /// Whether any op reads and writes the same buffer, or two tensors that are alive at the
    /// same time overlap in memory.
    fn assert_consistent(graph: &Graph, plan: &Plan) {
        let range = |tensor: TensorId| {
            let location = plan.locations[tensor];
            let size = graph.tensors[tensor].elements();
            assert!(location.offset + size <= plan.buffer_sizes[location.buffer]);
            (location.buffer, location.offset, location.offset + size)
        };
        for (index, op) in graph.ops.iter().enumerate() {
            let (buffer, ..) = range(op.output());
            if !matches!(op, Op::Concat { .. }) {
                for input in op.inputs() {
                    assert_ne!(range(input).0, buffer, "op {index} reads its output buffer");
                }
            }
        }
        // Liveness by brute force: tensors alive at the same op must not overlap unless one
        // sits inside the other's region on purpose (a Concat member).
        let mut alive: Vec<(usize, usize)> = vec![(usize::MAX, 0); graph.tensors.len()];
        let mut touch = |tensor: TensorId, index: usize| {
            alive[tensor].0 = alive[tensor].0.min(index);
            alive[tensor].1 = alive[tensor].1.max(index);
        };
        touch(graph.input, 0);
        for (index, op) in graph.ops.iter().enumerate() {
            touch(op.output(), index);
            op.inputs()
                .into_iter()
                .for_each(|input| touch(input, index));
        }
        touch(graph.output, graph.ops.len());
        let nested = |a: TensorId, b: TensorId| {
            let mut tensor = a;
            while let Some((parent, _)) = concat_parents(graph)[tensor] {
                if parent == b {
                    return true;
                }
                tensor = parent;
            }
            false
        };
        for a in 0..graph.tensors.len() {
            for b in a + 1..graph.tensors.len() {
                let overlap_in_time = alive[a].0 <= alive[b].1 && alive[b].0 <= alive[a].1;
                let (buffer_a, start_a, end_a) = range(a);
                let (buffer_b, start_b, end_b) = range(b);
                let overlap = buffer_a == buffer_b && start_a < end_b && start_b < end_a;
                if overlap_in_time && overlap {
                    assert!(nested(a, b) || nested(b, a), "tensors {a} and {b} collide");
                }
            }
        }
    }

    #[test]
    fn a_chain_reuses_two_buffers() {
        let mut g = GraphBuilder::new([3, 8, 8]);
        let mut x = g.input();
        for _ in 0..6 {
            x = g.relu(x);
        }
        let graph = g.finish(x);
        let plan = Plan::new(&graph);
        assert_eq!(plan.buffer_sizes, vec![3 * 64, 3 * 64]);
        assert_consistent(&graph, &plan);
    }

    #[test]
    fn concat_members_are_written_in_place_unless_they_cannot_be() {
        // h = relu(x); d = relu(h); c = cat(d, h, x): d and h may not share a group (relu(h)
        // would read and write it), and x is the network input.
        let mut g = GraphBuilder::new([2, 3, 5]);
        let x = g.input();
        let h = g.relu(x);
        let d = g.relu(h);
        let c = g.concat(&[d, h, x]);
        let out = g.sigmoid(c);
        let graph = g.finish(out);
        let plan = Plan::new(&graph);
        assert!(plan.in_place[h]);
        assert!(!plan.in_place[d]);
        assert!(!plan.in_place[x]);
        assert_eq!(plan.locations[h].offset, 2 * 15);
        assert_eq!(plan.locations[h].buffer, plan.locations[c].buffer);
        assert_consistent(&graph, &plan);
    }

    #[test]
    fn nested_concats_add_their_offsets() {
        let mut g = GraphBuilder::new([1, 2, 2]);
        let x = g.input();
        let a = g.relu(x);
        let b = g.sigmoid(x);
        let inner = g.concat(&[a, b]);
        let c = g.relu(x);
        let outer = g.concat(&[c, inner]);
        let out = g.sigmoid(outer);
        let graph = g.finish(out);
        let plan = Plan::new(&graph);
        assert!(plan.in_place[b] && plan.in_place[inner]);
        assert_eq!(plan.locations[b].buffer, plan.locations[outer].buffer);
        assert_eq!(plan.locations[b].offset, 4 + 4);
        assert_consistent(&graph, &plan);
    }
}
