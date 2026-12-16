# Default AI upscale model (#423)

The app's Settings → Neural Models offers one upscale model to download: **Real-ESRGAN
`realesr-general-x4v3`**, a 4× general-photo upscaler.

## Why this one

| | |
|---|---|
| Architecture | `SRVGGNetCompact`: 32 plain 3×3 convolutions with PReLU, a pixel shuffle and a nearest-neighbour skip. Only ops every ONNX Runtime provider (CPU, WebGPU) runs. |
| Size | 4.9 MB, so the download is quick and the network is cheap next to the larger upscalers. |
| Licence | Code and weights BSD-3-Clause (`THIRD_PARTY_NOTICES.md`). |
| Source | Published only as a PyTorch checkpoint (`realesr-general-x4v3.pth`, release `v0.2.5.0` of `xinntao/Real-ESRGAN`), so we convert it. |
| Quality | Sharper than bicubic on a 4× downscaled photo crop. It scores slightly *below* bicubic in PSNR (27.1 vs 27.7 dB on one crop), as perceptual upscalers do. It cannot restore text or very fine structure. |

**Limits:** quality was only compared by eye on a few photos. Larger models (Real-ESRGAN
x4plus, RealPLKSR, BSRGAN, SwinIR) may look better but cost more per tile; they can be installed
as `.dtmodel` packages meanwhile. On the CPU, one 256×256 tile took about 0.3 s (release build, one 300×220 image in 0.66 s); the GPU was not measured. A 2× variant is not offered; the export panel's 2×
is only available with a model that has one.

## Conversion

`rohditor_ml/upscale/` rebuilds the network as an ONNX graph straight from the checkpoint's
weights, without PyTorch. The checkpoint is read by an unpickler that only accepts tensors, and the
graph is checked against a NumPy implementation of the network (`ml/tests/upscale/`). The export
is deterministic for a given `onnx` release.

```sh
cd ml
uv run --with onnx --with onnxruntime python -m rohditor_ml.upscale.export
# -> runs/upscale/realesrgan-general-x4v3/{model_x4.onnx, model.json}
```

The graph has a fixed 256×256 input and a 1024×1024 output, named `input` and `output`; the
app's package manifest (`crates/engine/src/models/packages/realesrgan-general-x4v3.json`)
declares the tile size.

## Delivery and publishing

The app downloads `model_x4.onnx` from a release of this repository (pinned URL, SHA-256 and size
in `MODEL_DOWNLOADS`, `crates/engine/src/models/download.rs`) and installs it as the package
`<models>/rohditor-realesrgan-general-x4v3/` with the manifest above. It becomes the active upscale
model. Publishing follows `ml/masks.md` ("Publishing the Subject model"):

```sh
cp runs/upscale/realesrgan-general-x4v3/model_x4.onnx realesrgan-general-x4v3.onnx
gh release create models-2 realesrgan-general-x4v3.onnx --title "Upscale model 1" \
  --notes "Real-ESRGAN realesr-general-x4v3 (BSD-3-Clause) as ONNX, see ml/upscale.md"
```

`models-1` is reserved for the Subject mask model. If the exported file's checksum differs from
the one pinned (a different `onnx` release), pin the checksum of the file you publish.
