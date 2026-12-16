"""Real-ESRGAN's `SRVGGNetCompact` (`realesr-general-x4v3`) without PyTorch.

The network is a plain stack of 3x3 convolutions with PReLU activations, a pixel shuffle and a
nearest-neighbour copy of the input added to the result:

    body = conv(3 -> F), prelu, [conv(F -> F), prelu] * N, conv(F -> 3 * scale^2)
    out  = pixel_shuffle(body(x), scale) + nearest_upsample(x, scale)

so the ONNX graph is built directly from the checkpoint's weights, and the same weights drive a
small NumPy reference for the tests. Input and output are RGB in [0, 1], NCHW.
"""

from __future__ import annotations

import pickle
import zipfile
from pathlib import Path

import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper

OPSET = 17
IR_VERSION = 8  # what every onnxruntime release since 1.10 reads
INPUT_NAME = "input"
OUTPUT_NAME = "output"

_STORAGE_DTYPES = {"FloatStorage": np.float32, "HalfStorage": np.float16, "DoubleStorage": np.float64}


class _OrderedDict(dict):
    """Stands in for `collections.OrderedDict`; PyTorch also sets a `_metadata` attribute on it."""


class _Storage:
    def __init__(self, dtype: type) -> None:
        self.dtype = dtype


def _rebuild_tensor(storage: np.ndarray, offset: int, size: tuple, stride: tuple, *_ignored) -> np.ndarray:
    count = int(np.prod(size)) if size else 1
    flat = storage[offset : offset + count]
    return np.lib.stride_tricks.as_strided(
        flat, size, [s * flat.itemsize for s in stride]
    ).copy()


class _Unpickler(pickle.Unpickler):
    """Reads a PyTorch checkpoint, allowing only tensors and ordered dicts: nothing in the file
    can import or run other code."""

    def __init__(self, file, archive: zipfile.ZipFile, prefix: str) -> None:
        super().__init__(file)
        self.archive = archive
        self.prefix = prefix

    def find_class(self, module: str, name: str):
        if (module, name) == ("collections", "OrderedDict"):
            return _OrderedDict
        if (module, name) == ("torch._utils", "_rebuild_tensor_v2"):
            return _rebuild_tensor
        if module == "torch" and name in _STORAGE_DTYPES:
            return _Storage(_STORAGE_DTYPES[name])
        raise pickle.UnpicklingError(f"checkpoint wants {module}.{name}, which is not allowed")

    def persistent_load(self, pid):
        kind, storage, key, _location, _count = pid
        if kind != "storage":
            raise pickle.UnpicklingError(f"unknown persistent id {kind!r}")
        data = self.archive.read(f"{self.prefix}/data/{key}")
        return np.frombuffer(data, dtype=storage.dtype)


def read_state_dict(path: Path) -> dict[str, np.ndarray]:
    """The weights of a Real-ESRGAN `.pth` checkpoint (`params_ema`, else `params`)."""
    with zipfile.ZipFile(path) as archive:
        pickles = [n for n in archive.namelist() if n.endswith("/data.pkl")]
        if len(pickles) != 1:
            raise ValueError(f"{path} is not a PyTorch checkpoint")
        prefix = pickles[0].removesuffix("/data.pkl")
        with archive.open(pickles[0]) as file:
            checkpoint = _Unpickler(file, archive, prefix).load()
    for key in ("params_ema", "params"):
        if key in checkpoint:
            return checkpoint[key]
    raise ValueError(f"{path} has neither params_ema nor params")


class Layers:
    """The convolutions and PReLU slopes of a state dict, in network order."""

    def __init__(self, state: dict[str, np.ndarray]) -> None:
        body = sorted({int(k.split(".")[1]) for k in state if k.startswith("body.")})
        self.convs = [(state[f"body.{i}.weight"], state[f"body.{i}.bias"]) for i in body if f"body.{i}.bias" in state]
        self.slopes = [state[f"body.{i}.weight"] for i in body if f"body.{i}.bias" not in state]
        if len(self.slopes) != len(self.convs) - 1:
            raise ValueError("expected one PReLU after every convolution but the last")
        channels = self.convs[-1][0].shape[0]
        self.scale = int(round((channels / 3) ** 0.5))
        if 3 * self.scale**2 != channels:
            raise ValueError(f"last convolution has {channels} channels, not 3 * scale^2")


def build_onnx(state: dict[str, np.ndarray], tile: int) -> onnx.ModelProto:
    """The ONNX graph of `state` for a fixed `tile` x `tile` input."""
    layers = Layers(state)
    scale = layers.scale
    nodes, initializers = [], []

    def add(name: str, array: np.ndarray) -> str:
        initializers.append(numpy_helper.from_array(np.ascontiguousarray(array, np.float32), name))
        return name

    current = INPUT_NAME
    for i, (weight, bias) in enumerate(layers.convs):
        out = f"conv{i}"
        nodes.append(
            helper.make_node(
                "Conv", [current, add(f"w{i}", weight), add(f"b{i}", bias)], [out], kernel_shape=[3, 3], pads=[1] * 4
            )
        )
        current = out
        if i < len(layers.slopes):
            out = f"prelu{i}"
            slope = layers.slopes[i].reshape(-1, 1, 1)
            nodes.append(helper.make_node("PRelu", [current, add(f"s{i}", slope)], [out]))
            current = out
    nodes.append(helper.make_node("DepthToSpace", [current], ["shuffled"], blocksize=scale, mode="CRD"))
    scales = numpy_helper.from_array(np.array([1, 1, scale, scale], np.float32), "scales")
    initializers.append(scales)
    nodes.append(
        helper.make_node(
            "Resize",
            [INPUT_NAME, "", "scales"],
            ["base"],
            mode="nearest",
            coordinate_transformation_mode="asymmetric",
            nearest_mode="floor",
        )
    )
    nodes.append(helper.make_node("Add", ["shuffled", "base"], [OUTPUT_NAME]))

    shape = lambda side: [1, 3, side, side]  # noqa: E731
    graph = helper.make_graph(
        nodes,
        "srvgg_compact",
        [helper.make_tensor_value_info(INPUT_NAME, TensorProto.FLOAT, shape(tile))],
        [helper.make_tensor_value_info(OUTPUT_NAME, TensorProto.FLOAT, shape(tile * scale))],
        initializers,
    )
    model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", OPSET)], ir_version=IR_VERSION)
    onnx.checker.check_model(model, full_check=True)
    return model


def reference(state: dict[str, np.ndarray], x: np.ndarray) -> np.ndarray:
    """The same network in NumPy (slow): `x` is NCHW float32 in [0, 1]."""
    layers = Layers(state)
    scale = layers.scale

    def conv(a: np.ndarray, weight: np.ndarray, bias: np.ndarray) -> np.ndarray:
        _, _, h, w = a.shape
        padded = np.pad(a, ((0, 0), (0, 0), (1, 1), (1, 1)))
        out = np.zeros((1, weight.shape[0], h, w), np.float32)
        for dy in range(3):
            for dx in range(3):
                patch = padded[0, :, dy : dy + h, dx : dx + w]
                out[0] += np.einsum("oc,chw->ohw", weight[:, :, dy, dx], patch)
        return out + bias.reshape(1, -1, 1, 1)

    a = x
    for i, (weight, bias) in enumerate(layers.convs):
        a = conv(a, weight, bias)
        if i < len(layers.slopes):
            a = np.where(a >= 0, a, a * layers.slopes[i].reshape(1, -1, 1, 1))
    # pixel_shuffle: channel c * s^2 + i * s + j goes to (c, h * s + i, w * s + j)
    _, channels, h, w = a.shape
    a = a.reshape(1, 3, scale, scale, h, w).transpose(0, 1, 4, 2, 5, 3).reshape(1, 3, h * scale, w * scale)
    return a + x.repeat(scale, axis=2).repeat(scale, axis=3)
