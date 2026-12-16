"""Export the default upscale model to ONNX:

    uv run --with onnx --with onnxruntime python -m rohditor_ml.upscale.export

Downloads Real-ESRGAN's `realesr-general-x4v3.pth` from its upstream release, checks it against
the pinned SHA-256, builds the ONNX graph (no PyTorch needed, see `srvgg.py`), checks the graph
against a NumPy reference and writes `ml/runs/upscale/realesrgan-general-x4v3/`:

- `model_x4.onnx`: the file the app downloads (attach it to a `models-<n>` release).
- `model.json`: source, checksums and the tile size the app's manifest declares.

The output is deterministic for a given `onnx` release, so anyone can re-run this and compare
checksums. The weights stay local: never commit them.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import urllib.request
from pathlib import Path

import numpy as np
import onnx
import onnxruntime as ort

from ..paths import ML_ROOT
from . import srvgg

CHECKPOINT_URL = "https://github.com/xinntao/Real-ESRGAN/releases/download/v0.2.5.0/realesr-general-x4v3.pth"
CHECKPOINT_SHA256 = "8dc7edb9ac80ccdc30c3a5dca6616509367f05fbc184ad95b731f05bece96292"
# The input tile of the app's manifest (`crates/engine/src/models/packages/`). The network is
# fully convolutional; a larger tile wastes less on overlap, a smaller one needs less memory.
TILE = 256
# A small tile for the check against the NumPy reference, which is slow.
CHECK_TILE = 24
# Largest allowed difference between onnxruntime and the NumPy reference.
TOLERANCE = 1e-4
OUT_DIR = ML_ROOT / "runs" / "upscale" / "realesrgan-general-x4v3"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def fetch_checkpoint(directory: Path) -> Path:
    """Download the pinned checkpoint (once) and check its checksum."""
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "realesr-general-x4v3.pth"
    if not path.exists():
        urllib.request.urlretrieve(CHECKPOINT_URL, path)
    actual = sha256(path)
    if actual != CHECKPOINT_SHA256:
        raise ValueError(f"{path}: sha256 {actual}, expected {CHECKPOINT_SHA256}")
    return path


def check_against_reference(state: dict[str, np.ndarray]) -> float:
    """Largest difference between onnxruntime and the NumPy reference on a random tile."""
    model = srvgg.build_onnx(state, CHECK_TILE)
    session = ort.InferenceSession(model.SerializeToString(), providers=["CPUExecutionProvider"])
    x = np.random.default_rng(0).random((1, 3, CHECK_TILE, CHECK_TILE), dtype=np.float32)
    (got,) = session.run([srvgg.OUTPUT_NAME], {srvgg.INPUT_NAME: x})
    return float(np.abs(got - srvgg.reference(state, x)).max())


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--cache", type=Path, default=ML_ROOT / "runs" / "upscale" / "download")
    args = parser.parse_args()

    state = srvgg.read_state_dict(fetch_checkpoint(args.cache))
    difference = check_against_reference(state)
    if difference > TOLERANCE:
        raise SystemExit(f"onnxruntime differs from the reference by {difference}")
    print(f"onnxruntime matches the reference (max difference {difference:.2e})")

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    path = OUT_DIR / "model_x4.onnx"
    onnx.save(srvgg.build_onnx(state, TILE), path)
    info = {
        "id": "rohditor-realesrgan-general-x4v3",
        "source": CHECKPOINT_URL,
        "source_sha256": CHECKPOINT_SHA256,
        "licence": "BSD-3-Clause",
        "tile": TILE,
        "onnx": {"opset": srvgg.OPSET, "onnx": onnx.__version__, "sha256": sha256(path), "bytes": path.stat().st_size},
    }
    (OUT_DIR / "model.json").write_text(json.dumps(info, indent=2) + "\n")
    print(f"wrote {path} ({info['onnx']['bytes']} bytes, sha256 {info['onnx']['sha256']})")


if __name__ == "__main__":
    main()
