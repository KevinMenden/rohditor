use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use crate::PACKAGE_CONTRACT_VERSION;

struct RecordedCall {
    inputs: Vec<(String, Vec<usize>, Vec<f32>)>,
}

type RunnerFn =
    dyn Fn(&[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError> + Send + Sync;

struct MockSessionRunner {
    calls: AtomicUsize,
    recorded: Mutex<Vec<RecordedCall>>,
    handler: Box<RunnerFn>,
}

impl MockSessionRunner {
    fn new(
        handler: impl Fn(&[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError>
        + Send
        + Sync
        + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            recorded: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        })
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn take_calls(&self) -> Vec<RecordedCall> {
        std::mem::take(&mut *self.recorded.lock().expect("recorded mutex"))
    }
}

impl SessionRunner for MockSessionRunner {
    fn run(&self, inputs: &[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let snapshot = inputs
            .iter()
            .map(|(name, tensor)| {
                (
                    (*name).to_owned(),
                    tensor.shape().to_vec(),
                    tensor.data().to_vec(),
                )
            })
            .collect();
        self.recorded
            .lock()
            .expect("recorded mutex")
            .push(RecordedCall { inputs: snapshot });
        (self.handler)(inputs)
    }

    fn description(&self) -> String {
        "mock-session".to_owned()
    }
}

struct SharedRunner(Arc<MockSessionRunner>);

impl SessionRunner for SharedRunner {
    fn run(&self, inputs: &[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError> {
        self.0.run(inputs)
    }

    fn description(&self) -> String {
        self.0.description()
    }
}

fn test_id(tag: u8) -> ModelId {
    ModelId {
        contract_version: PACKAGE_CONTRACT_VERSION,
        sha256: [tag; 32],
    }
}

fn fake_encoder_outputs(image: &Tensor) -> Vec<(String, Tensor)> {
    let mean = image.data().iter().sum::<f32>() / image.data().len().max(1) as f32;
    vec![
        (
            "high_res_feats_0".to_owned(),
            Tensor::new(vec![1, 2, 4, 4], vec![mean; 32]).expect("hr0"),
        ),
        (
            "high_res_feats_1".to_owned(),
            Tensor::new(vec![1, 2, 2, 2], vec![0.25; 8]).expect("hr1"),
        ),
        (
            "image_embed".to_owned(),
            Tensor::new(vec![1, 4, 2, 2], vec![0.5; 16]).expect("embed"),
        ),
    ]
}

fn srgb_photo(width: usize, height: usize, rgb: [u8; 3]) -> DisplayRgbImage<u8> {
    let mut data = Vec::with_capacity(width * height * 3);
    for _ in 0..(width * height) {
        data.extend_from_slice(&rgb);
    }
    DisplayRgbImage::new(width, height, width * 3, DisplayColorSpace::SRGB, data).expect("photo")
}

#[test]
fn preprocessing_preserves_aspect_zero_pads_and_imagenet_normalizes() {
    let encoder = MockSessionRunner::new(|inputs| {
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].0, "image");
        Ok(fake_encoder_outputs(inputs[0].1))
    });
    let decoder = MockSessionRunner::new(|_| Ok(Vec::new()));

    let segmenter = InteractiveSegmenter::new(
        Box::new(SharedRunner(Arc::clone(&encoder))),
        Box::new(SharedRunner(Arc::clone(&decoder))),
        test_id(1),
    )
    .with_sizes(16, 4)
    .expect("sizes");

    // Landscape 12x6 -> scaled to 16x8, bottom rows 8..16 zero-padded.
    let landscape = srgb_photo(12, 6, [120, 60, 240]);
    let emb = segmenter.encode(&landscape, &|| false).expect("encode");
    assert_eq!(
        (
            emb.image_width(),
            emb.image_height(),
            emb.scaled_width(),
            emb.scaled_height()
        ),
        (12, 6, 16, 8)
    );
    assert!((emb.scale() - 16.0 / 12.0).abs() < 1e-6);

    let calls = encoder.take_calls();
    assert_eq!(calls.len(), 1);
    let (_, shape, tensor) = &calls[0].inputs[0];
    assert_eq!(shape, &[1, 3, 16, 16]);
    let plane = 16 * 16;
    let rgb = [120.0_f32, 60.0, 240.0];
    for c in 0..3 {
        let expected_norm = (rgb[c] / 255.0 - IMAGENET_MEAN[c]) / IMAGENET_STD[c];
        for y in 0..8 {
            for x in 0..16 {
                let got = tensor[c * plane + y * 16 + x];
                assert!(
                    (got - expected_norm).abs() < 1e-4,
                    "landscape valid c={c} ({x},{y}): got {got}, expected {expected_norm}"
                );
            }
        }
        for y in 8..16 {
            for x in 0..16 {
                assert_eq!(
                    tensor[c * plane + y * 16 + x],
                    0.0,
                    "landscape padding c={c} ({x},{y}) must be exact zero"
                );
            }
        }
    }

    // Portrait 6x12 (with non-tight row stride) -> scaled to 8x16, right cols 8..16 zero-padded.
    let stride = 6 * 3 + 5;
    let mut padded_bytes = vec![99_u8; 12 * stride];
    for y in 0..12 {
        for x in 0..6 {
            padded_bytes[y * stride + x * 3] = 200;
            padded_bytes[y * stride + x * 3 + 1] = 100;
            padded_bytes[y * stride + x * 3 + 2] = 50;
        }
    }
    let portrait =
        DisplayRgbImage::new(6, 12, stride, DisplayColorSpace::SRGB, padded_bytes).expect("img");
    let portrait_emb = segmenter.encode(&portrait, &|| false).expect("portrait");
    assert_eq!(
        (portrait_emb.scaled_width(), portrait_emb.scaled_height()),
        (8, 16)
    );
    let calls = encoder.take_calls();
    let (_, _, p_tensor) = &calls[0].inputs[0];
    for c in 0..3 {
        let val = [200.0_f32, 100.0, 50.0][c];
        let expected_norm = (val / 255.0 - IMAGENET_MEAN[c]) / IMAGENET_STD[c];
        for y in 0..16 {
            for x in 0..8 {
                assert!((p_tensor[c * plane + y * 16 + x] - expected_norm).abs() < 1e-4);
            }
            for x in 8..16 {
                assert_eq!(p_tensor[c * plane + y * 16 + x], 0.0);
            }
        }
    }
}

#[test]
fn decode_selects_highest_iou_unpads_cleanly_and_supports_refinement_and_low_res_modes() {
    let encoder = MockSessionRunner::new(|inputs| Ok(fake_encoder_outputs(inputs[0].1)));
    let decoder = MockSessionRunner::new(|inputs| {
        let coords = inputs
            .iter()
            .find(|(name, _)| *name == "point_coords")
            .expect("point_coords")
            .1;
        let labels = inputs
            .iter()
            .find(|(name, _)| *name == "point_labels")
            .expect("point_labels")
            .1;
        let has_mask = inputs
            .iter()
            .find(|(name, _)| *name == "has_mask_input")
            .expect("has_mask_input")
            .1;
        let mask_input = inputs
            .iter()
            .find(|(name, _)| *name == "mask_input")
            .expect("mask_input")
            .1;

        assert_eq!(labels.shape()[0], 1);
        assert_eq!(coords.shape(), &[1, labels.shape()[1], 2]);
        assert_eq!(mask_input.shape(), &[1, 1, 8, 8]);
        assert_eq!(has_mask.shape(), &[1]);

        // Candidate 0 = all -5, candidate 1 (highest IoU = 0.91) has valid [0..16, 0..8] at +2.0 (or +4.0 when refining),
        // and extreme -1e5 in the padded rows 8..16 to verify padding cannot bleed into the mask.
        let mut masks = vec![-5.0_f32; 3 * 16 * 16];
        let win_logit = if has_mask.data()[0] > 0.5 { 4.0 } else { 2.0 };
        for y in 0..8 {
            for x in 0..16 {
                masks[16 * 16 + y * 16 + x] = win_logit;
            }
        }
        for y in 8..16 {
            for x in 0..16 {
                masks[16 * 16 + y * 16 + x] = -1.0e5;
            }
        }

        // Put distinct values into low_res_masks for candidate 1 ([0..64] filled with 0.75 + i*0.01).
        let mut low_res = vec![-1.0_f32; 3 * 8 * 8];
        for i in 0..(8 * 8) {
            low_res[8 * 8 + i] = 0.75 + i as f32 * 0.01;
        }

        Ok(vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 3, 16, 16], masks).expect("masks"),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 3], vec![0.42, 0.91, 0.77]).expect("ious"),
            ),
            (
                "low_res_masks".to_owned(),
                Tensor::new(vec![1, 3, 8, 8], low_res).expect("low_res"),
            ),
        ])
    });

    let segmenter = InteractiveSegmenter::new(
        Box::new(SharedRunner(Arc::clone(&encoder))),
        Box::new(SharedRunner(Arc::clone(&decoder))),
        test_id(2),
    )
    .with_sizes(16, 8)
    .expect("sizes");

    let photo = srgb_photo(12, 6, [128, 128, 128]);
    let embedding = segmenter.encode(&photo, &|| false).expect("encode");
    assert_eq!(encoder.call_count(), 1);
    assert!(embedding.byte_size() > 0);

    // First click (no previous mask): check coordinates, padding point, zero mask_input, unpadding, sigmoid.
    let p1 = PromptPoint::foreground(0.25, 0.5);
    let first = segmenter
        .decode(&embedding, &[p1], None, &|| false)
        .expect("decode 1");
    assert_eq!(encoder.call_count(), 1);
    assert_eq!(first.selected_candidate, 1);
    assert!((first.iou - 0.91).abs() < 1e-6);
    assert_eq!((first.mask.width(), first.mask.height()), (12, 6));
    let expected_first = 1.0_f32 / (1.0 + (-2.0_f32).exp());
    for &prob in first.mask.data() {
        assert!((prob - expected_first).abs() < 1e-5, "got {prob}");
    }
    assert_eq!(first.low_res_mask.size(), 8);
    assert!((first.low_res_mask.data()[0] - 0.75).abs() < 1e-6);

    let first_call = decoder.take_calls().pop().expect("call 1");
    let coords = &first_call
        .inputs
        .iter()
        .find(|i| i.0 == "point_coords")
        .expect("coords")
        .2;
    let labels = &first_call
        .inputs
        .iter()
        .find(|i| i.0 == "point_labels")
        .expect("labels")
        .2;
    let has_mask = &first_call
        .inputs
        .iter()
        .find(|i| i.0 == "has_mask_input")
        .expect("has_mask")
        .2;
    let mask_in = &first_call
        .inputs
        .iter()
        .find(|i| i.0 == "mask_input")
        .expect("mask_in")
        .2;
    // (0.25 * 12 * 16/12 = 4.0, 0.5 * 6 * 16/12 = 4.0) + SAM padding point (0, 0)
    assert_eq!(coords, &[4.0, 4.0, 0.0, 0.0]);
    assert_eq!(labels, &[1.0, -1.0]);
    assert_eq!(has_mask, &[0.0]);
    assert!(mask_in.iter().all(|&v| v == 0.0));

    // Second click reusing cached embedding and previous_mask: encoder still called once.
    let p2 = PromptPoint::background(0.75, 0.25);
    let second = segmenter
        .decode(&embedding, &[p1, p2], Some(&first.low_res_mask), &|| false)
        .expect("decode 2");
    assert_eq!(encoder.call_count(), 1);
    let expected_second = 1.0_f32 / (1.0 + (-4.0_f32).exp());
    for &prob in second.mask.data() {
        assert!((prob - expected_second).abs() < 1e-5);
    }

    let second_call = decoder.take_calls().pop().expect("call 2");
    let coords2 = &second_call
        .inputs
        .iter()
        .find(|i| i.0 == "point_coords")
        .expect("coords2")
        .2;
    let labels2 = &second_call
        .inputs
        .iter()
        .find(|i| i.0 == "point_labels")
        .expect("labels2")
        .2;
    let has_mask2 = &second_call
        .inputs
        .iter()
        .find(|i| i.0 == "has_mask_input")
        .expect("has_mask2")
        .2;
    let mask_in2 = &second_call
        .inputs
        .iter()
        .find(|i| i.0 == "mask_input")
        .expect("mask_in2")
        .2;
    assert_eq!(coords2, &[4.0, 4.0, 12.0, 2.0, 0.0, 0.0]);
    assert_eq!(labels2, &[1.0, 0.0, -1.0]);
    assert_eq!(has_mask2, &[1.0]);
    assert_eq!(mask_in2, first.low_res_mask.data());

    // 2-output decoder at low_res_size directly (256x256 darktable-ai SAM2 variant) and full-res resize mode.
    let low_res_only_dec = MockSessionRunner::new(|_| {
        Ok(vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 1, 8, 8], vec![1.5; 64]).expect("8x8"),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 1], vec![0.88]).expect("iou"),
            ),
        ])
    });
    let low_res_seg = InteractiveSegmenter::new(
        Box::new(SharedRunner(Arc::clone(&encoder))),
        Box::new(SharedRunner(low_res_only_dec)),
        test_id(2),
    )
    .with_sizes(16, 8)
    .expect("sizes");
    let low_res_out = low_res_seg
        .decode(&embedding, &[p1], None, &|| false)
        .expect("2-output low-res");
    assert_eq!(low_res_out.low_res_mask.data(), &[1.5; 64]);

    let full_res_only_dec = MockSessionRunner::new(|_| {
        Ok(vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 1, 16, 16], vec![3.0; 256]).expect("16x16"),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 1], vec![0.9]).expect("iou"),
            ),
        ])
    });
    let full_res_seg = InteractiveSegmenter::new(
        Box::new(SharedRunner(Arc::clone(&encoder))),
        Box::new(SharedRunner(full_res_only_dec)),
        test_id(2),
    )
    .with_sizes(16, 8)
    .expect("sizes");
    let full_res_out = full_res_seg
        .decode(&embedding, &[p1], None, &|| false)
        .expect("2-output resized");
    assert_eq!(full_res_out.low_res_mask.size(), 8);
    assert!(
        full_res_out
            .low_res_mask
            .data()
            .iter()
            .all(|&v| (v - 3.0).abs() < 1e-5)
    );
}

#[test]
fn interactive_segmenter_validates_inputs_cancellation_and_bad_outputs() {
    let valid_encoder = MockSessionRunner::new(|inputs| Ok(fake_encoder_outputs(inputs[0].1)));
    let valid_decoder = MockSessionRunner::new(|_| {
        Ok(vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 2, 8, 8], vec![0.0; 128]).expect("m"),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 2], vec![0.5, 0.7]).expect("iou"),
            ),
        ])
    });

    let seg = InteractiveSegmenter::new(
        Box::new(SharedRunner(Arc::clone(&valid_encoder))),
        Box::new(SharedRunner(Arc::clone(&valid_decoder))),
        test_id(10),
    )
    .with_sizes(16, 8)
    .expect("sizes");

    // Empty / non-sRGB / invalid sizes / cancelled encode.
    assert!(matches!(
        InteractiveSegmenter::new(
            Box::new(SharedRunner(Arc::clone(&valid_encoder))),
            Box::new(SharedRunner(Arc::clone(&valid_decoder))),
            test_id(10),
        )
        .with_sizes(0, 8),
        Err(NeuralError::InvalidInput { .. })
    ));
    assert!(matches!(
        LowResMask::new(0, Vec::new()),
        Err(NeuralError::InvalidInput { .. })
    ));
    assert!(matches!(
        LowResMask::new(2, vec![0.0, 0.0, f32::NAN, 0.0]),
        Err(NeuralError::InvalidInput { .. })
    ));

    assert!(DisplayRgbImage::new(0, 0, 0, DisplayColorSpace::SRGB, Vec::<u8>::new()).is_err());

    let p3 =
        DisplayRgbImage::new(4, 4, 12, DisplayColorSpace::DISPLAY_P3, vec![0; 48]).expect("p3");
    assert!(matches!(
        seg.encode(&p3, &|| false),
        Err(NeuralError::InvalidInput { .. })
    ));

    let photo = srgb_photo(8, 6, [10, 20, 30]);
    let cancelled = AtomicBool::new(true);
    assert!(matches!(
        seg.encode(&photo, &|| cancelled.load(Ordering::Relaxed)),
        Err(NeuralError::Cancelled)
    ));
    assert_eq!(valid_encoder.call_count(), 0);

    let emb = seg.encode(&photo, &|| false).expect("encode ok");

    // Bad decode inputs: cancelled, empty points, OOB/NaN coordinates, mismatched embedding, wrong low-res size.
    assert!(matches!(
        seg.decode(&emb, &[PromptPoint::foreground(0.5, 0.5)], None, &|| true),
        Err(NeuralError::Cancelled)
    ));
    assert!(matches!(
        seg.decode(&emb, &[], None, &|| false),
        Err(NeuralError::InvalidInput { .. })
    ));
    assert!(matches!(
        seg.decode(&emb, &[PromptPoint::foreground(1.1, 0.5)], None, &|| false),
        Err(NeuralError::InvalidInput { .. })
    ));
    assert!(matches!(
        seg.decode(
            &emb,
            &[PromptPoint::foreground(f32::NAN, 0.5)],
            None,
            &|| false
        ),
        Err(NeuralError::InvalidInput { .. })
    ));

    let other_seg = InteractiveSegmenter::new(
        Box::new(SharedRunner(Arc::clone(&valid_encoder))),
        Box::new(SharedRunner(Arc::clone(&valid_decoder))),
        test_id(11),
    )
    .with_sizes(16, 8)
    .expect("sizes");
    assert!(matches!(
        other_seg.decode(&emb, &[PromptPoint::foreground(0.5, 0.5)], None, &|| false),
        Err(NeuralError::InvalidInput { .. })
    ));
    let wrong_prev = LowResMask::new(4, vec![0.0; 16]).expect("4x4");
    assert!(matches!(
        seg.decode(
            &emb,
            &[PromptPoint::foreground(0.5, 0.5)],
            Some(&wrong_prev),
            &|| false
        ),
        Err(NeuralError::InvalidInput { .. })
    ));

    // Encoder missing output or non-finite output.
    let bad_enc = InteractiveSegmenter::new(
        Box::new(SharedRunner(MockSessionRunner::new(|_| {
            Ok(vec![(
                "image_embed".to_owned(),
                Tensor::new(vec![1, 1, 1, 1], vec![f32::NAN]).expect("nan"),
            )])
        }))),
        Box::new(SharedRunner(Arc::clone(&valid_decoder))),
        test_id(12),
    )
    .with_sizes(16, 8)
    .expect("sizes");
    assert!(matches!(
        bad_enc.encode(&photo, &|| false),
        Err(NeuralError::Runtime { .. })
    ));

    // Decoder bad shapes, mismatched candidate counts, missing output, non-finite IoU/low_res.
    for bad_outputs in [
        vec![(
            "iou_predictions".to_owned(),
            Tensor::new(vec![1, 1], vec![0.5]).expect("missing masks"),
        )],
        vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 8, 8], vec![0.0; 64]).expect("3D masks"),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 1], vec![0.5]).expect("iou"),
            ),
        ],
        vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 2, 8, 8], vec![0.0; 128]).expect("2 cands"),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 1], vec![0.5]).expect("1 iou"),
            ),
        ],
        vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 1, 8, 8], vec![0.0; 64]).expect("1 mask"),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 1], vec![f32::INFINITY]).expect("inf iou"),
            ),
        ],
        vec![
            (
                "masks".to_owned(),
                Tensor::new(vec![1, 1, 8, 8], vec![0.0; 64]).expect("1 mask"),
            ),
            (
                "iou_predictions".to_owned(),
                Tensor::new(vec![1, 1], vec![0.9]).expect("iou"),
            ),
            (
                "low_res_masks".to_owned(),
                Tensor::new(vec![1, 1, 4, 4], vec![0.0; 16]).expect("wrong low_res dims"),
            ),
        ],
    ] {
        let outputs = Arc::new(bad_outputs);
        let bad_dec = InteractiveSegmenter::new(
            Box::new(SharedRunner(Arc::clone(&valid_encoder))),
            Box::new(SharedRunner(MockSessionRunner::new(move |_| {
                Ok((*outputs).clone())
            }))),
            test_id(10),
        )
        .with_sizes(16, 8)
        .expect("sizes");
        assert!(
            matches!(
                bad_dec.decode(&emb, &[PromptPoint::foreground(0.5, 0.5)], None, &|| false),
                Err(NeuralError::Runtime { .. })
            ),
            "expected Runtime error for malformed decoder output"
        );
    }
}
