"""The SRVGGNetCompact ONNX graph against its NumPy reference, and the checkpoint reader."""

import pickle
import zipfile

import numpy as np
import onnxruntime as ort
import pytest

from rohditor_ml.upscale import srvgg


def random_state(features: int = 4, convs: int = 2, scale: int = 4) -> dict[str, np.ndarray]:
    """Random weights with the key layout of a Real-ESRGAN `SRVGGNetCompact` checkpoint."""
    rng = np.random.default_rng(1)
    state, index = {}, 0

    def conv(inputs: int, outputs: int) -> None:
        nonlocal index
        state[f"body.{index}.weight"] = rng.normal(0, 0.3, (outputs, inputs, 3, 3)).astype(np.float32)
        state[f"body.{index}.bias"] = rng.normal(0, 0.1, outputs).astype(np.float32)
        index += 1

    def prelu() -> None:
        nonlocal index
        state[f"body.{index}.weight"] = rng.uniform(0.0, 0.5, features).astype(np.float32)
        index += 1

    conv(3, features)
    prelu()
    for _ in range(convs):
        conv(features, features)
        prelu()
    conv(features, 3 * scale**2)
    return state


def test_onnx_graph_matches_the_numpy_reference():
    state = random_state()
    # Random content differs in x, y and every channel, so a swapped axis, channel or shuffle
    # order shows up.
    x = np.random.default_rng(2).random((1, 3, 12, 12), dtype=np.float32)
    session = ort.InferenceSession(srvgg.build_onnx(state, 12).SerializeToString(), providers=["CPUExecutionProvider"])
    (got,) = session.run([srvgg.OUTPUT_NAME], {srvgg.INPUT_NAME: x})
    assert got.shape == (1, 3, 48, 48)
    np.testing.assert_allclose(got, srvgg.reference(state, x), atol=1e-4)


def test_output_adds_the_nearest_upsampled_input():
    # With all-zero weights the network outputs only its skip connection.
    state = {k: np.zeros_like(v) for k, v in random_state().items()}
    x = np.random.default_rng(3).random((1, 3, 8, 8), dtype=np.float32)
    session = ort.InferenceSession(srvgg.build_onnx(state, 8).SerializeToString(), providers=["CPUExecutionProvider"])
    (got,) = session.run([srvgg.OUTPUT_NAME], {srvgg.INPUT_NAME: x})
    np.testing.assert_array_equal(got, x.repeat(4, axis=2).repeat(4, axis=3))


def test_a_checkpoint_may_only_contain_tensors(tmp_path):
    class Evil:
        def __reduce__(self):
            return (__import__("os").system, ("true",))

    path = tmp_path / "evil.pth"
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr("archive/data.pkl", pickle.dumps({"params": Evil()}))
    with pytest.raises(pickle.UnpicklingError, match="not allowed"):
        srvgg.read_state_dict(path)
