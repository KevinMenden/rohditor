#![allow(clippy::unwrap_used)]
//! Segmentation tests with in-process runners (no ONNX Runtime needed).

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rohditor_image::DisplayColorSpace;

use super::*;

const ID: ModelId = ModelId {
    contract_version: 1,
    sha256: [9; 32],
};

/// Records its input and answers with `respond(size)` values.
struct Recording<F: Fn(usize) -> Vec<f32> + Send + Sync> {
    input: Mutex<Option<TileTensor>>,
    calls: AtomicUsize,
    respond: F,
}

impl<F: Fn(usize) -> Vec<f32> + Send + Sync> TileRunner for &'static Recording<F> {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.input.lock().unwrap() = Some(input.clone());
        let size = input.height();
        TileTensor::new(1, size, size, (self.respond)(size))
    }
}

fn recording<F: Fn(usize) -> Vec<f32> + Send + Sync + 'static>(
    respond: F,
) -> &'static Recording<F> {
    Box::leak(Box::new(Recording {
        input: Mutex::new(None),
        calls: AtomicUsize::new(0),
        respond,
    }))
}

fn spec(size: usize, output: MaskOutput) -> SegmentationSpec {
    SegmentationSpec {
        input_size: size,
        output,
        output_index: 0,
    }
}

fn photo(
    width: usize,
    height: usize,
    row_stride: usize,
    pixel: impl Fn(usize, usize) -> [u8; 3],
) -> DisplayRgbImage<u8> {
    let mut data = vec![0; row_stride * height];
    for y in 0..height {
        for x in 0..width {
            data[y * row_stride + x * 3..][..3].copy_from_slice(&pixel(x, y));
        }
    }
    DisplayRgbImage::new(width, height, row_stride, DisplayColorSpace::SRGB, data).unwrap()
}

fn never() -> bool {
    false
}

#[test]
fn the_input_is_normalised_with_imagenet_statistics_in_planar_order() {
    let runner = recording(|size| vec![0.0; size * size]);
    // A 4x3 photo with padded rows is squashed to 4x4. The width already
    // matches, so along a row the values are exactly (v / 255 - mean) / std.
    let image = photo(4, 3, 4 * 3 + 5, |x, y| [x as u8 * 10, y as u8 * 20, 255]);
    let segmenter = Segmenter::new(Box::new(runner), spec(4, MaskOutput::Probability), ID);
    segmenter.segment(&image, &never).unwrap();
    let input = runner.input.lock().unwrap().take().unwrap();
    assert_eq!(input.shape(), [1, 3, 4, 4]);
    let expected_red = |x: usize| (f32::from(x as u8 * 10) / 255.0 - 0.485) / 0.229;
    for x in 0..4 {
        assert!((input.plane(0)[x] - expected_red(x)).abs() < 1e-5, "x={x}");
    }
    // Blue is constant 255.
    let blue = (1.0 - 0.406) / 0.225;
    assert!(input.plane(2).iter().all(|v| (v - blue).abs() < 1e-5));
    // Green grows with y: the squash stretches 3 rows over 4.
    assert!(input.plane(1)[0] < input.plane(1)[15]);
}

#[test]
fn logits_become_probabilities() {
    let runner = recording(|size| {
        let mut values = vec![0.0; size * size];
        values[0] = 100.0;
        values[1] = -100.0;
        values
    });
    let image = photo(4, 4, 12, |_, _| [0; 3]);
    let segmenter = Segmenter::new(Box::new(runner), spec(4, MaskOutput::Logits), ID);
    let mask = segmenter.segment(&image, &never).unwrap();
    assert_eq!((mask.width(), mask.height()), (4, 4));
    assert_eq!(mask.data()[0], 1.0);
    assert!(mask.data()[1] < 1e-6);
    assert_eq!(mask.data()[2], 0.5);
}

#[test]
fn probabilities_are_clamped() {
    let runner = recording(|size| (0..size * size).map(|i| i as f32 - 1.0).collect());
    let image = photo(4, 4, 12, |_, _| [0; 3]);
    let segmenter = Segmenter::new(Box::new(runner), spec(4, MaskOutput::Probability), ID);
    let mask = segmenter.segment(&image, &never).unwrap();
    assert_eq!(mask.data()[0], 0.0);
    assert_eq!(mask.data()[1], 0.0);
    assert!(mask.data().iter().all(|v| (0.0..=1.0).contains(v)));
    assert_eq!(*mask.data().last().unwrap(), 1.0);
}

#[test]
fn the_mask_is_stretched_back_to_the_photo() {
    // Left half of the network output is 1, the right half 0; the photo is
    // wide and short, so the stretch is not square.
    let runner = recording(|size| {
        (0..size * size)
            .map(|i| if i % size < size / 2 { 1.0 } else { 0.0 })
            .collect()
    });
    let image = photo(6, 2, 18, |_, _| [128; 3]);
    let segmenter = Segmenter::new(Box::new(runner), spec(4, MaskOutput::Probability), ID);
    let mask = segmenter.segment(&image, &never).unwrap();
    assert_eq!((mask.width(), mask.height()), (6, 2));
    for row in mask.data().chunks(6) {
        assert_eq!(row[0], 1.0);
        assert_eq!(row[5], 0.0);
        assert!(row.windows(2).all(|pair| pair[0] >= pair[1]), "{row:?}");
    }
}

#[test]
fn cancellation_stops_before_the_network_pass_but_not_after_it() {
    let runner = recording(|size| vec![0.5; size * size]);
    let image = photo(4, 4, 12, |_, _| [0; 3]);
    let segmenter = Segmenter::new(Box::new(runner), spec(4, MaskOutput::Probability), ID);

    let error = segmenter.segment(&image, &|| true).unwrap_err();
    assert_eq!(error, NeuralError::Cancelled);
    assert_eq!(runner.calls.load(Ordering::SeqCst), 0);

    // Cancelled while the pass runs: the finished mask is still returned.
    let cancelled = || runner.calls.load(Ordering::SeqCst) > 0;
    assert!(segmenter.segment(&image, &cancelled).is_ok());
    assert_eq!(runner.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn a_wrong_output_shape_is_an_error() {
    let image = photo(4, 4, 12, |_, _| [0; 3]);

    /// Answers with three channels instead of one mask.
    struct ThreeChannels;
    impl TileRunner for ThreeChannels {
        fn run_tile(&self, _input: &TileTensor) -> Result<TileTensor, NeuralError> {
            TileTensor::new(3, 4, 4, vec![0.0; 3 * 4 * 4])
        }
    }
    let segmenter = Segmenter::new(
        Box::new(ThreeChannels),
        spec(4, MaskOutput::Probability),
        ID,
    );
    assert!(matches!(
        segmenter.segment(&image, &never),
        Err(NeuralError::UnexpectedOutputShape { .. })
    ));
}

#[test]
fn a_non_finite_output_is_an_error() {
    let runner = recording(|size| {
        let mut values = vec![0.5; size * size];
        values[3] = f32::NAN;
        values
    });
    let image = photo(4, 4, 12, |_, _| [0; 3]);
    let segmenter = Segmenter::new(Box::new(runner), spec(4, MaskOutput::Logits), ID);
    assert!(matches!(
        segmenter.segment(&image, &never),
        Err(NeuralError::Runtime { .. })
    ));
}

#[test]
fn mask_maps_check_their_size() {
    assert!(MaskMap::new(2, 3, vec![0.0; 6]).is_ok());
    assert!(MaskMap::new(2, 3, vec![0.0; 5]).is_err());
}
