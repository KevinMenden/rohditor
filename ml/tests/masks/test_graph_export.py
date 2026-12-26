"""The ONNX -> WGSL-runner graph converter.

Each test builds a small graph shaped like a PyTorch export, converts it, runs
the converted graph with the NumPy reference below (the meaning of every
`graph.json` op, as the WGSL kernels in `crates/neural-gpu` implement it) and
compares with onnxruntime on the original ONNX.
"""

import json

import numpy as np
import pytest

onnx = pytest.importorskip("onnx")
onnxruntime = pytest.importorskip("onnxruntime")

from onnx import TensorProto, helper, numpy_helper  # noqa: E402

from rohditor_ml.masks.graph_export import ExportError, convert, pooled_size  # noqa: E402

# --- NumPy reference of graph.json ---------------------------------------------


def conv(x, w, b, dilation, pads, relu, residual):
    _, cin, h, wd = x.shape
    kh, kw = w.shape[2:]
    dh, dw = dilation
    top, left, bottom, right = pads
    padded = np.pad(x[0].astype(np.float64), ((0, 0), (top, bottom), (left, right)))
    oh, ow = h + top + bottom - dh * (kh - 1), wd + left + right - dw * (kw - 1)
    y = np.zeros((w.shape[0], oh, ow)) + b[:, None, None]
    for ky in range(kh):
        for kx in range(kw):
            patch = padded[:, ky * dh:ky * dh + oh, kx * dw:kx * dw + ow]
            y += np.einsum("oc,chw->ohw", w[:, :, ky, kx], patch)
    if relu:
        y = np.maximum(y, 0)
    if residual is not None:
        y = y + residual[0]
    return y[None]


def max_pool(x, out_shape, kernel, stride, pads):
    y = np.empty(out_shape)
    for oy in range(out_shape[2]):
        for ox in range(out_shape[3]):
            y0, x0 = oy * stride[0] - pads[0], ox * stride[1] - pads[1]
            window = x[:, :, max(y0, 0):y0 + kernel[0], max(x0, 0):x0 + kernel[1]]
            y[:, :, oy, ox] = window.max(axis=(2, 3))
    return y


def source_coordinates(out_size, in_size, scale, mode):
    x = np.arange(out_size, dtype=np.float64)
    if mode == "align_corners":
        s = x * (in_size - 1) / (out_size - 1) if out_size > 1 else 0 * x
    elif mode == "asymmetric":
        s = x / scale
    elif mode == "half_pixel":
        s = (x + 0.5) / scale - 0.5
    else:  # pytorch_half_pixel
        s = (x + 0.5) / scale - 0.5 if out_size > 1 else 0 * x
    s = np.clip(s, 0, in_size - 1)
    lo = np.floor(s).astype(int)
    hi = np.minimum(lo + 1, in_size - 1)
    return lo, hi, s - lo


def resize(x, out_shape, mode, scale):
    y0, y1, fy = source_coordinates(out_shape[2], x.shape[2], scale[0], mode)
    x0, x1, fx = source_coordinates(out_shape[3], x.shape[3], scale[1], mode)
    rows = x[:, :, y0] * (1 - fy)[:, None] + x[:, :, y1] * fy[:, None]
    return rows[:, :, :, x0] * (1 - fx) + rows[:, :, :, x1] * fx


def run_graph(out_dir, x):
    graph = json.loads((out_dir / "graph.json").read_text())
    weights = np.fromfile(out_dir / "weights.bin", "<f4")
    blob = lambda entry: weights[entry[0] // 4:entry[0] // 4 + entry[1]]  # noqa: E731
    shapes = [tuple(t["shape"]) for t in graph["tensors"]]
    values = {graph["input"]: x.astype(np.float64)}
    for op in graph["ops"]:
        out = op["output"]
        if op["op"] == "conv":
            cin = shapes[op["input"]][1]
            w = blob(op["weight"]).reshape(shapes[out][1], cin, *op["kernel"])
            residual = values[op["residual"]] if op["residual"] is not None else None
            values[out] = conv(values[op["input"]], w, blob(op["bias"]), op["dilation"], op["pads"], op["relu"],
                               residual)
        elif op["op"] == "max_pool":
            values[out] = max_pool(values[op["input"]], shapes[out], op["kernel"], op["stride"], op["pads"])
        elif op["op"] == "resize":
            values[out] = resize(values[op["input"]], shapes[out], op["coordinate_mode"], op["scale"])
        elif op["op"] == "concat":
            values[out] = np.concatenate([values[i] for i in op["inputs"]], axis=1)
        elif op["op"] == "add":
            values[out] = values[op["inputs"][0]] + values[op["inputs"][1]]
        elif op["op"] == "relu":
            values[out] = np.maximum(values[op["input"]], 0)
        elif op["op"] == "sigmoid":
            values[out] = 1 / (1 + np.exp(-values[op["input"]]))
        else:
            raise AssertionError(op["op"])
        assert values[out].shape == shapes[out], op
    return graph, values[graph["output"]]


# --- Test graphs -------------------------------------------------------------------


class Graph:
    def __init__(self, seed=0):
        self.nodes, self.inits, self.rng, self.n = [], [], np.random.default_rng(seed), 0

    def name(self, prefix):
        self.n += 1
        return f"{prefix}{self.n}"

    def const(self, array):
        name = self.name("c")
        self.inits.append(numpy_helper.from_array(np.asarray(array), name))
        return name

    def node(self, op, inputs, outputs=1, **attrs):
        names = [self.name(op.lower()) for _ in range(outputs)]
        self.nodes.append(helper.make_node(op, inputs, names, name=names[0], **attrs))
        return names[0] if outputs == 1 else names

    def conv(self, x, cin, cout, k=3, dil=1, bias=True):
        w = self.const(self.rng.normal(0, 0.3, (cout, cin, k, k)).astype(np.float32))
        inputs = [x, w] + ([self.const(self.rng.normal(0, 0.1, cout).astype(np.float32))] if bias else [])
        pad = dil * (k // 2)
        return self.node("Conv", inputs, kernel_shape=[k, k], pads=[pad] * 4, dilations=[dil, dil])

    def batch_norm(self, x, c):
        r = self.rng
        params = [r.uniform(0.5, 1.5, c), r.normal(0, 0.1, c), r.normal(0, 0.1, c), r.uniform(0.5, 2, c)]
        return self.node("BatchNormalization", [x, *(self.const(p.astype(np.float32)) for p in params)],
                         epsilon=1e-3)

    def upsample_like(self, x, target):
        """`F.interpolate(x, size=target.shape[2:], mode="bilinear")` as PyTorch exports it at opset 11."""
        shape = self.node("Shape", [target])
        dims = []
        for axis in (2, 3):
            index = self.node("Constant", [], value=numpy_helper.from_array(np.array(axis, np.int64)))
            dims.append(self.node("Unsqueeze", [self.node("Gather", [shape, index], axis=0)], axes=[0]))
        hw = self.node("Concat", dims, axis=0)
        nc = self.node("Slice", [self.node("Shape", [x]), self.const(np.array([0])), self.const(np.array([2])),
                                 self.const(np.array([0]))])
        sizes = self.node("Cast", [self.node("Concat", [nc, hw], axis=0)], to=TensorProto.INT64)
        empty = numpy_helper.from_array(np.array([], np.float32))
        roi = self.node("Constant", [], value=empty)
        scales = self.node("Constant", [], value=empty)
        return self.node("Resize", [x, roi, scales, sizes], mode="linear",
                         coordinate_transformation_mode="pytorch_half_pixel")

    def save(self, path, outputs, shape, opset=11):
        graph = helper.make_graph(
            self.nodes, "test", [helper.make_tensor_value_info("x", TensorProto.FLOAT, shape)],
            [helper.make_tensor_value_info(o, TensorProto.FLOAT, None) for o in outputs], self.inits)
        model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", opset)])
        model.ir_version = 7
        onnx.save(model, str(path))


def reference_output(path, x, index=0):
    session = onnxruntime.InferenceSession(str(path), providers=["CPUExecutionProvider"])
    return session.run(None, {"x": x})[index]


def pytorch_style_unet(path, shape):
    """A two-level U-Net block like U²-Net's RSU, as an unfused PyTorch export:
    Conv without bias + BatchNormalization + Relu, ceil-mode pooling of an odd
    size, a dilated bottom, Resize sizes from a Shape chain, Concat, residual Add,
    a second output."""
    g = Graph()

    def relu(x, cin, cout, dil=1):
        return g.node("Relu", [g.batch_norm(g.conv(x, cin, cout, dil=dil, bias=False), cout)])

    hxin = relu("x", 3, 5)
    h1 = relu(hxin, 5, 3)
    pooled = g.node("MaxPool", [h1], kernel_shape=[2, 2], strides=[2, 2], ceil_mode=1)
    h2 = relu(pooled, 3, 3, dil=2)
    d2 = g.upsample_like(h2, h1)
    d1 = relu(g.node("Concat", [d2, h1], axis=1), 6, 5)
    out = g.node("Sigmoid", [g.node("Add", [d1, hxin])])
    side = g.node("Sigmoid", [g.conv(h2, 3, 1)])
    g.save(path, [out, side], shape)


def test_pytorch_export_is_folded_and_matches_onnxruntime(tmp_path):
    shape = [1, 3, 9, 7]  # odd sizes: ceil-mode pooling, then a resize by 9/5 x 7/4
    pytorch_style_unet(tmp_path / "unet.onnx", shape)
    x = np.random.default_rng(1).normal(0, 1, shape).astype(np.float32)
    convert(tmp_path / "unet.onnx", tmp_path / "out")
    graph, y = run_graph(tmp_path / "out", x)

    kinds = [op["op"] for op in graph["ops"]]
    assert kinds == ["conv", "conv", "max_pool", "conv", "resize", "concat", "conv", "sigmoid"]
    convs = [op for op in graph["ops"] if op["op"] == "conv"]
    assert all(op["relu"] for op in convs)
    assert [op["residual"] is not None for op in convs] == [False, False, False, True]
    assert convs[2]["dilation"] == [2, 2] and convs[2]["pads"] == [2, 2, 2, 2]
    assert graph["tensors"][graph["ops"][2]["output"]]["shape"] == [1, 3, 5, 4]
    resize_op = graph["ops"][4]
    assert resize_op["coordinate_mode"] == "pytorch_half_pixel"
    np.testing.assert_allclose(resize_op["scale"], [9 / 5, 7 / 4])
    np.testing.assert_allclose(y, reference_output(tmp_path / "unet.onnx", x), atol=1e-5)


def test_the_second_output_can_be_chosen(tmp_path):
    shape = [1, 3, 9, 7]
    pytorch_style_unet(tmp_path / "unet.onnx", shape)
    x = np.random.default_rng(2).normal(0, 1, shape).astype(np.float32)
    convert(tmp_path / "unet.onnx", tmp_path / "out", output_index=1)
    graph, y = run_graph(tmp_path / "out", x)
    assert "resize" not in [op["op"] for op in graph["ops"]]
    np.testing.assert_allclose(y, reference_output(tmp_path / "unet.onnx", x, 1), atol=1e-5)


@pytest.mark.parametrize("mode", ["half_pixel", "align_corners", "asymmetric"])
def test_resize_modes_and_scales_match_onnxruntime(tmp_path, mode):
    g = Graph()
    y = g.node("Resize", ["x", g.const(np.array([], np.float32)), g.const(np.array([1, 1, 1.75, 0.6], np.float32))],
               mode="linear", coordinate_transformation_mode=mode)
    g.save(tmp_path / "r.onnx", [y], [1, 2, 4, 10])
    x = np.random.default_rng(3).normal(0, 1, (1, 2, 4, 10)).astype(np.float32)
    convert(tmp_path / "r.onnx", tmp_path / "out")
    graph, out = run_graph(tmp_path / "out", x)
    assert graph["tensors"][graph["output"]]["shape"] == [1, 2, 7, 6]
    np.testing.assert_allclose(out, reference_output(tmp_path / "r.onnx", x), atol=1e-5)


def test_opset_9_upsample_is_an_asymmetric_resize(tmp_path):
    g = Graph()
    y = g.node("Upsample", [g.conv("x", 2, 3), g.const(np.array([1, 1, 2, 3], np.float32))], mode="linear")
    g.save(tmp_path / "u.onnx", [y], [1, 2, 3, 5], opset=9)
    x = np.random.default_rng(4).normal(0, 1, (1, 2, 3, 5)).astype(np.float32)
    convert(tmp_path / "u.onnx", tmp_path / "out")
    graph, out = run_graph(tmp_path / "out", x)
    assert graph["ops"][-1]["coordinate_mode"] == "asymmetric"
    np.testing.assert_allclose(out, reference_output(tmp_path / "u.onnx", x), atol=1e-5)


def test_a_dynamic_input_needs_a_size(tmp_path):
    g = Graph()
    y = g.node("Relu", [g.conv("x", 3, 2)])
    g.save(tmp_path / "d.onnx", [y], [1, 3, "height", "width"])
    with pytest.raises(ExportError, match="--size"):
        convert(tmp_path / "d.onnx", tmp_path / "out")
    graph = convert(tmp_path / "d.onnx", tmp_path / "out", size=6)
    assert graph["tensors"][graph["output"]]["shape"] == [1, 2, 6, 6]


def test_unsupported_ops_are_listed(tmp_path):
    g = Graph()
    h = g.node("Softmax", [g.conv("x", 3, 4)], axis=1)
    y = g.node("Add", [g.node("Erf", [h]), g.node("Erf", [h])])
    g.save(tmp_path / "s.onnx", [y], [1, 3, 4, 4])
    with pytest.raises(ExportError, match=r"unsupported ops: Erf \(2\), Softmax \(1\)"):
        convert(tmp_path / "s.onnx", tmp_path / "out")


def test_ceil_mode_pool_sizes_follow_onnx():
    assert pooled_size(9, 2, 2, 0, 0, ceil=True) == 5
    assert pooled_size(9, 2, 2, 0, 0, ceil=False) == 4
    # The last window would start in the right padding only: dropped.
    assert pooled_size(4, 2, 2, 0, 1, ceil=True) == 2


def test_sky_export_writes_wgsl_graph_next_to_onnx(tmp_path, monkeypatch):
    from dataclasses import replace

    from PIL import Image
    from rohditor_ml.masks import export as mask_export
    from rohditor_ml.masks.models import SKY, SUBJECT

    assert SKY.wgsl_graph is True
    assert SUBJECT.wgsl_graph is False

    g = Graph()
    y = g.node("Sigmoid", [g.conv("x", 3, 1)])
    src_onnx = tmp_path / "src.onnx"
    g.save(src_onnx, [y], [1, 3, 8, 8])
    photo = tmp_path / "sample.png"
    Image.fromarray(np.zeros((8, 8, 3), dtype=np.uint8)).save(photo)

    small_sky = replace(SKY, size=8)
    monkeypatch.setattr(
        mask_export,
        "fetch",
        lambda hub_file: photo if hub_file == small_sky.sample_photo else src_onnx,
    )
    out = tmp_path / "skyseg"
    mask_export.export(small_sky, out)

    assert (out / "model.onnx").is_file()
    assert (out / "graph.json").is_file()
    assert (out / "weights.bin").is_file()
    assert not (out / "graph.json.part").exists()
    assert not (out / "weights.bin.part").exists()


def test_chained_residual_adds_keep_both_terms(tmp_path):
    g = Graph()
    c = g.conv("x", 3, 2)
    a = g.conv("x", 3, 2)
    b = g.conv("x", 3, 2)
    s = g.node("Add", [c, a])
    t = g.node("Add", [s, b])
    onnx_path = tmp_path / "chained.onnx"
    g.save(onnx_path, [t], [1, 3, 6, 6])

    x = np.random.default_rng(7).normal(0, 1, (1, 3, 6, 6)).astype(np.float32)
    convert(onnx_path, tmp_path / "out")
    graph, out = run_graph(tmp_path / "out", x)

    # One add may fuse into `conv`; the second must stay as a standalone `add`.
    assert any(op["op"] == "add" for op in graph["ops"])
    np.testing.assert_allclose(out, reference_output(onnx_path, x), atol=1e-5)
