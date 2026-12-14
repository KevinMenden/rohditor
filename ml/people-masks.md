# AI masks: people (#347)

Part of epic #160, next to `ml/masks.md` (Subject, Sky). This is a decision note, not an
implementation. **Status: provisional.** The candidates below were compared from model cards,
papers and the existing code only: Hugging Face is blocked in the cloud container this was
written in, so nothing was run. The measurements in "Spike" decide the final pick.

Per Kevin (#347, 11 Dec): ONNX Runtime stays, so any standard ONNX model run through `ort`
is first-class, and non-commercial terms are fine. Weights are downloaded on request
(Settings → Neural Models), never bundled.

## What a "people" mask needs

Lightroom's people masks are two problems:

1. **Which person.** One mask per person, even in a group, even when a person is small in a
   landscape.
2. **Which part.** Face, hair, skin, clothes (Lightroom adds eyes, lips, teeth, eyebrows).

BiRefNet_lite already finds a person when the person is the *salient subject*, but it cannot
split a group into people or into parts. Today's runner (`rohditor_neural::Segmenter`) is
single-channel: one square input, one probability map. A parts model has N classes at a
non-square input, so the runner needs a multi-class output (argmax or per-class
probabilities).

## Candidates

| model | classes | input | params / ONNX | weights licence | fit |
|---|---|---|---|---|---|
| **fashn-human-parser** (SegFormer-B4) | 18: face, hair, top, dress, skirt, pants, belt, bag, hat, scarf, glasses, arms, hands, legs, feet, torso, jewelry | 384×576 | 64 M; no published ONNX (SegFormer exports cleanly, see skywater_seg) | NVIDIA Source Code Licence (non-commercial); training data is FASHN's private set | clean part split for portraits and full-body shots; single person, small people lose detail |
| **Sapiens-seg 0.3B** (Meta) | 28: face/neck, hair, torso, upper/lower clothing, apparel, arms, legs, hands, feet, shoes, socks, lips, teeth, tongue | 1024×768 | 336 M, ~1.2 TFLOPs; `onnx-community/sapiens-seg-0.3b` has 1.36 GB fp32, 679 MB fp16 | CC BY-NC 4.0 | best detail (lips, teeth); heavy download and compute, one person per image |
| **MediaPipe multiclass selfie** | 6: hair, body skin, face skin, clothes, others, background | 256² (a 512² variant is described in the card) | small; `.tflite`, needs tf2onnx | Apache-2.0 (model card by Google, 2023) | tiny, exactly the Lightroom parts; trained on selfies, soft at 256², weaker in low light |
| mattmdjaga/segformer_b2_clothes | 18 (ATR labels), mIoU 0.69 | not stated | 27 M, ONNX tagged | NVIDIA SegFormer licence | no hands, skin split only by limbs; weaker than fashn |
| skywater_seg (SegFormer-B2) | person only (IoU 77.8 %) | 384² | 25 M, ONNX 95 MB | MIT | useful as a cheap "is there a person" gate, not for parts |
| SAM 2.1 (Hiera-T) | instances, promptable | 1024² | 27 M | Apache-2.0 | already used for object selection (#388); not class-aware |

Sources: [fashn-human-parser](https://huggingface.co/fashn-ai/fashn-human-parser),
[Sapiens-seg 0.3B](https://huggingface.co/facebook/sapiens-seg-0.3b-torchscript) and its
[ONNX files](https://huggingface.co/onnx-community/sapiens-seg-0.3b),
[MediaPipe image segmenter](https://developers.google.com/edge/mediapipe/solutions/vision/image_segmenter),
[segformer_b2_clothes](https://huggingface.co/mattmdjaga/segformer_b2_clothes),
[skywater_seg](https://huggingface.co/Realcat/skywater_seg).

## Recommendation

**Two stages, reusing object selection for the person.**

1. **Person** = a mask from the existing interactive model (object selection, #388): the user
   clicks a person, or later a detector proposes people (see "Open decisions"). This gives
   instances without new model weights, and the mask's bounding box gives a crop.
2. **Parts** = a parts model on that *crop* (padded box, resized to the model's input), so a
   small person in a landscape gets the model's full resolution. Part probabilities are
   multiplied by the person mask, which removes a neighbour's parts that fall in the crop,
   then mapped back to the proxy.

**Default parts model: fashn-human-parser**, with **MediaPipe** as the baseline in the spike
and **Sapiens 0.3B** as a possible later "high quality" download. Reasons:

- fashn has the most useful classes for editing (face, hair, arms, hands, legs, torso, and
  clothes split into top / dress / skirt / pants) at a cost close to BiRefNet_lite.
- Cropping to the person removes its main weakness (small people, "single-person").
- Sapiens is better but is a 1.4 GB download with an estimated tens of seconds on CPU
  (not measured); that is a later option, not the default.
- MediaPipe has the cleanest licence and is the cheapest, but 256² is coarse for hair and
  face edges. If the spike shows it is good enough on crops, prefer it for its size.

Whatever model wins, full-resolution edge refinement (guided filter, #89) is needed, as for
Sky and Subject.

**Not recommended for v1:** per-person instances by a detector. It adds a second model and a
second download, and click-to-select covers the use case first.

## Recipe and UI shape

**One mask layer (holding one raster component) per (person, part group), created from a picker; stored as the raster
every AI mask already is.** Not a new parametric mask type.

- Add `AiMaskKind::Person { part }` (alongside `Subject`, `Sky`, `Object`), where `part` is the
  part group (Person, Face, Hair, Skin, Clothes). The recipe then records which part a
  component is, and the layer label reads "Person", "Hair", "Skin". Like `Object`, the
  component stores a raster (`MaskShape::Raster`) and is **not re-detectable**: it came from a
  click, and the clicks are not stored, so "Detect again" does not apply to it.
- Part groups in the UI (a fixed list, mapped from each model's classes in `model.json`):
  **Person** (whole), **Face**, **Hair**, **Skin** (face + body skin), **Clothes**; Sapiens
  could add Lips / Teeth / Eyes later.
- UI: after "Add people mask" and a click on a person, the panel shows toggle chips for the
  part groups. Each chip creates (or removes) one Mask layer holding one raster Component; each layer keeps its own
  adjustments. This matches how Subject / Sky / Object work today and needs no UI for
  "N people × M parts" up front.
- Limits: `MAX_RASTER_MASKS` counts raster components, 8 per recipe. A group photo with several people
  and parts reaches it quickly; raising it or merging people into one component is a
  follow-up for the implementation issue to decide.
- Schema: the new `AiMaskKind::Person { part }` variant, a bump of `EDIT_RECIPE_SCHEMA_VERSION`,
  and a GLOSSARY update for the new kind.

## Delivery and export

Same pipeline as Subject and Sky: `ml/rohditor_ml/masks/` exports ONNX plus `model.json`
(contract: input size, mean/std, class list and group mapping); the file is pinned in
`MODEL_DOWNLOADS` with a SHA-256. fashn has no published ONNX, so it is exported from the
PyTorch weights and attached to a `models-<n>` release, as BiRefNet_lite was. Sapiens and
MediaPipe-via-tf2onnx would be pinned from their own hosts.

## Spike (measurements that decide the model)

Needs network access to Hugging Face, so it cannot run in the cloud container as configured.
For fashn, Sapiens fp16 and MediaPipe 256² / 512², on ~20 photos (portrait, two-person,
group of 5+, small person in a landscape, backlit, dark skin, hat / glasses, sleeveless):

- Visual quality of face / hair / skin / clothes edges, per class, full frame vs padded crop.
- CPU latency and peak RSS on 4 cores (as in `ml/masks.md`), then GPU providers on the
  RX 9070 XT and Apple Silicon.
- Whether the ONNX export runs on `ort` unchanged and its max error against PyTorch.

## Open decisions

- **Auto person detection** (Lightroom lists all people on open): needs a detector or a
  class-aware instance model. Candidates not evaluated here: a COCO panoptic model such as
  Mask2Former (Apache-2.0), or a person detector feeding box prompts to SAM (the interactive
  runner takes points only today). Decide after v1 ships.
- Eyes, lips, teeth, eyebrows: only Sapiens has lips and teeth; skip until it is a default.
