//! Each kernel against the CPU reference on small, asymmetric graphs: odd channel counts,
//! sizes that fill no tile, dilation, ceil-mode pooling and non-integer resize ratios.

use rohditor_neural::{TileRunner as _, TileTensor};

use super::graphs::{ConvSpec, GraphBuilder, Noise};
use super::{device, max_error, reference};
use crate::graph::{CoordinateMode, TensorId};
use crate::runner::WgslRunner;

/// Run the graph on the GPU and on the CPU and compare.
fn check(builder: GraphBuilder, output: TensorId, tolerance: f32) {
    let (graph, weights) = builder.finish_with_weights(output);
    let [_, channels, height, width] = graph.input_tensor().shape.map(|d| d as usize);
    let input = Noise::new(3).values(channels * height * width);
    let expected = reference::run(&graph, &weights, &input);
    let (_guard, device, queue) = device();
    let runner = WgslRunner::from_graph(&graph, &weights, device, queue).expect("the graph loads");
    let input = TileTensor::new(channels, height, width, input).expect("input tensor");
    let actual = runner.run_tile(&input).expect("the graph runs");
    assert_eq!(
        actual.shape(),
        graph.output_tensor().shape.map(|d| d as usize)
    );
    let error = max_error(actual.data(), &expected);
    assert!(error <= tolerance, "max error {error}");
}

#[test]
#[ignore = "requires a GPU adapter"]
fn dilated_conv_with_few_outputs() {
    // 3 outputs: the 4-channel tile, partly empty; 5 inputs: one partial channel step.
    let mut g = GraphBuilder::new([5, 5, 7]);
    let y = g.conv(g.input(), ConvSpec::same(3, 3, 2));
    check(g, y, 1e-5);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn conv_with_asymmetric_padding_then_1x1() {
    // 13 outputs (16-channel tile), 19 inputs (two channel steps), a kernel dilated along x
    // only and padding that changes the size, then a 1x1 without ReLU (negative outputs).
    let mut g = GraphBuilder::new([19, 6, 9]);
    let spec = ConvSpec {
        out_channels: 13,
        kernel: [3, 3],
        dilation: [1, 2],
        pads: [1, 0, 0, 2],
        relu: true,
        residual: None,
    };
    let h = g.conv(g.input(), spec);
    assert_eq!(g.shape(h), [1, 13, 5, 7]);
    let y = g.conv(
        h,
        ConvSpec {
            relu: false,
            ..ConvSpec::same(7, 1, 1)
        },
    );
    check(g, y, 1e-5);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn wide_conv_with_a_residual() {
    // 67 outputs: two 64-channel tiles; 99 pixels: two 64-pixel tiles; then the fused
    // `relu(conv(h)) + h`.
    let mut g = GraphBuilder::new([3, 9, 11]);
    let h = g.conv(g.input(), ConvSpec::same(67, 3, 1));
    let y = g.conv(
        h,
        ConvSpec {
            residual: Some(h),
            ..ConvSpec::same(67, 3, 1)
        },
    );
    check(g, y, 1e-5);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn max_pool_in_ceil_mode_and_with_padding() {
    let mut g = GraphBuilder::new([3, 5, 7]);
    let pooled = g.max_pool(g.input(), [2, 2], [2, 2], [0; 4], true);
    assert_eq!(g.shape(pooled), [1, 3, 3, 4]);
    let y = g.max_pool(pooled, [3, 2], [2, 1], [1, 0, 1, 1], false);
    assert_eq!(g.shape(y), [1, 3, 2, 4]);
    check(g, y, 0.0);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn resize_in_every_coordinate_mode() {
    let modes = [
        CoordinateMode::HalfPixel,
        CoordinateMode::PytorchHalfPixel,
        CoordinateMode::AlignCorners,
        CoordinateMode::Asymmetric,
    ];
    // Up by 8/5 x 10/7, down by 3/5 x 4/7, and to a single row (pytorch_half_pixel and
    // align_corners special-case a size of 1).
    for mode in modes {
        for size in [[8, 10], [3, 4], [1, 9]] {
            let mut g = GraphBuilder::new([2, 5, 7]);
            let y = g.resize(g.input(), size, mode);
            check(g, y, 1e-6);
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn concat_in_place_and_copied_with_elementwise_ops() {
    // `d` reads `h`, so only one of them can sit in the concat's buffer; `x` is the network
    // input and is copied. Then unfused add, ReLU and sigmoid.
    let mut g = GraphBuilder::new([2, 5, 3]);
    let x = g.input();
    let h = g.conv(x, ConvSpec::same(3, 3, 1));
    let d = g.conv(
        h,
        ConvSpec {
            relu: false,
            ..ConvSpec::same(4, 3, 1)
        },
    );
    let c = g.concat(&[d, h, x]);
    let r = g.relu(c);
    let s = g.add(c, r);
    let y = g.sigmoid(s);
    check(g, y, 1e-6);
}
