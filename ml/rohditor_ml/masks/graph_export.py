"""Convert a segmentation ONNX into a static graph for the WGSL runner
(`crates/neural-gpu`):

    uv run --group masks python -m rohditor_ml.masks.graph_export model.onnx OUT_DIR [--size 320]

Writes `OUT_DIR/graph.json` (ops in topological order, tensor shapes,
attributes, weight offsets) and `OUT_DIR/weights.bin` (little-endian float32).

The supported op set is what U²-Net (skyseg) needs: Conv, BatchNormalization,
Relu, MaxPool, Resize/Upsample (bilinear), Concat, Add, Sigmoid, Identity.
Everything else fails with a list of the unsupported ops. On the way:

- The input size is fixed (`--size`, or the model's own static size) and every
  shape is resolved statically.
- Parameters that are computed in the graph (PyTorch exports `Resize` sizes
  from a Shape/Gather/Slice/Concat/Cast chain) are evaluated once with
  onnxruntime and become constants; the shape subgraphs are dropped.
- BatchNormalization is folded into the Conv before it, a Relu after a Conv
  becomes the Conv's activation, and a residual Add after a Conv becomes its
  epilogue.
- Resize/Upsample become a resize to a static size with a coordinate mode and
  the scale ONNX uses in the coordinate transform.

Only one network output is kept (`--output`, default 0); the rest of the graph
that does not feed it is dropped.

`graph.json` layout (all tensors are float32 NCHW with batch 1):

    {"format": "rohditor-wgsl-graph", "version": 1, "source": ..., "sha256": ...,
     "input": 0, "output": <tensor>, "tensors": [{"name", "shape"}],
     "ops": [{"op": "conv", "input", "output", "residual" (or null), "kernel": [kh, kw],
              "dilation": [dh, dw], "pads": [top, left, bottom, right], "relu",
              "weight": [byte offset, count] (OIHW), "bias": [byte offset, count]},
             {"op": "max_pool", "input", "output", "kernel", "stride", "pads"},
             {"op": "resize", "input", "output", "coordinate_mode", "scale": [sh, sw]},
             {"op": "concat", "inputs", "output"}, {"op": "add", "inputs", "output"},
             {"op": "relu" | "sigmoid", "input", "output"}]}

Max pooling's ceil mode is already in the output shape: a window is clipped to
the input, so the runner only needs the kernel, stride and padding.
"""

from __future__ import annotations

import argparse
import collections
import hashlib
import json
import math
import sys
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

FORMAT = "rohditor-wgsl-graph"
VERSION = 1

SUPPORTED = {"Conv", "BatchNormalization", "Relu", "MaxPool", "Resize", "Upsample", "Concat", "Add",
             "Sigmoid", "Identity"}
# Inputs of supported ops that are parameters, not activations: they must be
# constant once the shape subgraphs are evaluated.
PARAMETER_INPUTS = {"Conv": (1, 2), "BatchNormalization": (1, 2, 3, 4), "Resize": (1, 2, 3),
                    "Upsample": (1,)}
COORDINATE_MODES = {"half_pixel", "pytorch_half_pixel", "align_corners", "asymmetric"}


class ExportError(ValueError):
    """The model cannot be expressed in the runner's op set."""


@dataclass
class Op:
    """One op of the lowered graph, before tensors get numbers."""

    op: str
    inputs: list[str]
    output: str
    attrs: dict = field(default_factory=dict)
    # Conv only: OIHW weights and the bias.
    weight: np.ndarray | None = None
    bias: np.ndarray | None = None
    residual: str | None = None


# --- Reading the ONNX graph -------------------------------------------------


def attributes(node) -> dict:
    from onnx import helper

    return {a.name: helper.get_attribute_value(a) for a in node.attribute}


def opset(model) -> int:
    return next(o.version for o in model.opset_import if o.domain in ("", "ai.onnx"))


def fix_input(model, size: int | None) -> tuple[str, tuple[int, ...]]:
    """Give the single network input a static `[1, C, S, S]` shape, in place."""
    initializers = {i.name for i in model.graph.initializer}
    inputs = [i for i in model.graph.input if i.name not in initializers]
    if len(inputs) != 1:
        raise ExportError(f"expected one network input, found {[i.name for i in inputs]}")
    dims = inputs[0].type.tensor_type.shape.dim
    if len(dims) != 4:
        raise ExportError(f"the input {inputs[0].name} has rank {len(dims)}, expected NCHW")
    shape = []
    for axis, dim in enumerate(dims):
        static = dim.dim_value if dim.HasField("dim_value") else None
        wanted = {0: 1, 1: static or 3}.get(axis, size if size is not None else static)
        if wanted is None:
            raise ExportError(f"input axis {axis} is dynamic: pass --size")
        if static is not None and static != wanted:
            raise ExportError(f"input axis {axis} is fixed to {static}, not {wanted}")
        dim.Clear()
        dim.dim_value = wanted
        shape.append(wanted)
    return inputs[0].name, tuple(shape)


def constants(model) -> dict[str, np.ndarray]:
    """Initializers and the outputs of Constant nodes."""
    from onnx import numpy_helper

    values = {i.name: numpy_helper.to_array(i) for i in model.graph.initializer}
    for node in model.graph.node:
        if node.op_type == "Constant":
            attr = node.attribute[0]
            if attr.name != "value":
                raise ExportError(f"Constant {node.name} uses {attr.name}, only value is supported")
            values[node.output[0]] = numpy_helper.to_array(attr.t)
    return values


def needed_nodes(model, output: str, input_name: str, values: dict) -> list:
    """The nodes the output depends on through activations, in graph (topological) order.

    Parameter inputs are not followed: they are constants by now, so the shape
    subgraphs that computed them drop out.
    """
    producer = {out: node for node in model.graph.node for out in node.output}
    needed, stack = set(), [output]
    while stack:
        name = stack.pop()
        if name in values or name == input_name or name == "":
            continue
        node = producer.get(name)
        if node is None:
            raise ExportError(f"no node produces {name}")
        if id(node) in needed:
            continue
        needed.add(id(node))
        parameters = PARAMETER_INPUTS.get(node.op_type, ())
        stack.extend(x for i, x in enumerate(node.input) if i not in parameters)
    return [node for node in model.graph.node if id(node) in needed]


def evaluate_parameters(model, nodes, input_name: str, shape: tuple[int, ...], values: dict) -> None:
    """Compute the parameter inputs of `nodes` that the graph derives at run time
    (from Shape chains) once, with onnxruntime on a zero input, and add them to
    `values`."""
    import onnx
    import onnxruntime
    from onnx import helper

    wanted = list(dict.fromkeys(
        x for node in nodes for i, x in enumerate(node.input)
        if i in PARAMETER_INPUTS.get(node.op_type, ()) and x and x not in values))
    if not wanted:
        return
    inferred = onnx.shape_inference.infer_shapes(model)
    types = {v.name: v.type.tensor_type.elem_type
             for v in (*inferred.graph.value_info, *inferred.graph.output, *inferred.graph.input)}
    probe = onnx.ModelProto()
    probe.CopyFrom(model)
    del probe.graph.output[:]
    for name in wanted:
        if not types.get(name):
            raise ExportError(f"cannot infer the type of the computed parameter {name}")
        probe.graph.output.append(helper.make_tensor_value_info(name, types[name], None))
    session = onnxruntime.InferenceSession(probe.SerializeToString(), providers=["CPUExecutionProvider"])
    results = session.run(wanted, {input_name: np.zeros(shape, np.float32)})
    values.update(zip(wanted, results))


def check_supported(nodes) -> None:
    unsupported = collections.Counter(
        n.op_type for n in nodes if n.op_type not in SUPPORTED or n.domain not in ("", "ai.onnx"))
    if unsupported:
        listed = ", ".join(f"{op} ({count})" for op, count in sorted(unsupported.items()))
        raise ExportError(f"unsupported ops: {listed}. The WGSL runner supports {', '.join(sorted(SUPPORTED))}")


# --- Lowering ---------------------------------------------------------------


def pads4(attrs: dict, node) -> list[int]:
    """ONNX pads `[top, left, bottom, right]`; only explicit padding is supported."""
    if attrs.get("auto_pad", b"NOTSET") not in (b"NOTSET", "NOTSET", b"VALID", "VALID"):
        raise ExportError(f"{node.op_type} {node.name}: auto_pad {attrs['auto_pad']} is not supported")
    return [int(p) for p in attrs.get("pads", [0, 0, 0, 0])]


def lower_conv(node, inputs, attrs, values, shape):
    weight = values[inputs[1]].astype(np.float32)
    if weight.ndim != 4:
        raise ExportError(f"Conv {node.name} is not 2D")
    if attrs.get("group", 1) != 1 or list(attrs.get("strides", [1, 1])) != [1, 1]:
        raise ExportError(f"Conv {node.name}: only group 1 and stride 1 are supported")
    has_bias = len(inputs) > 2 and inputs[2]
    bias = values[inputs[2]].astype(np.float32) if has_bias else np.zeros(weight.shape[0], np.float32)
    kh, kw = weight.shape[2:]
    dh, dw = (int(d) for d in attrs.get("dilations", [1, 1]))
    top, left, bottom, right = pads4(attrs, node)
    if weight.shape[1] != shape[1]:
        raise ExportError(f"Conv {node.name}: weights take {weight.shape[1]} channels, input has {shape[1]}")
    out = (1, weight.shape[0], shape[2] + top + bottom - dh * (kh - 1), shape[3] + left + right - dw * (kw - 1))
    op = Op("conv", [inputs[0]], node.output[0],
            {"kernel": [kh, kw], "dilation": [dh, dw], "pads": [top, left, bottom, right], "relu": False},
            weight=weight, bias=bias)
    return op, out


def pooled_size(size: int, kernel: int, stride: int, begin: int, end: int, ceil: bool) -> int:
    """ONNX/PyTorch pooling output size; in ceil mode the last window must start
    inside the input or the left padding."""
    span = size + begin + end - kernel
    out = (math.ceil(span / stride) if ceil else span // stride) + 1
    if ceil and (out - 1) * stride >= size + begin:
        out -= 1
    return out


def lower_max_pool(node, inputs, attrs, shape):
    if len(node.output) > 1 and node.output[1]:
        raise ExportError(f"MaxPool {node.name}: the Indices output is not supported")
    if any(d != 1 for d in attrs.get("dilations", [1, 1])) or attrs.get("storage_order", 0) != 0:
        raise ExportError(f"MaxPool {node.name}: dilation and storage_order are not supported")
    kh, kw = attrs["kernel_shape"]
    sh, sw = attrs.get("strides", [1, 1])
    top, left, bottom, right = pads4(attrs, node)
    ceil = bool(attrs.get("ceil_mode", 0))
    out = (1, shape[1], pooled_size(shape[2], kh, sh, top, bottom, ceil),
           pooled_size(shape[3], kw, sw, left, right, ceil))
    return Op("max_pool", [inputs[0]], node.output[0],
              {"kernel": [kh, kw], "stride": [sh, sw], "pads": [top, left, bottom, right]}), out


def resize_target(node, scales, sizes, shape):
    """Output shape and the per-axis scale ONNX uses in the coordinate transform."""
    if sizes is not None and sizes.size:
        out = tuple(int(s) for s in sizes)
        scale = [out[2] / shape[2], out[3] / shape[3]]
    elif scales is not None and scales.size:
        scales = [float(s) for s in scales.astype(np.float32)]
        if scales[0] != 1 or scales[1] != 1:
            raise ExportError(f"{node.op_type} {node.name} scales batch or channels")
        # onnxruntime: int64(input * scale), in float32.
        out = (1, shape[1], int(np.float32(shape[2]) * np.float32(scales[2])),
               int(np.float32(shape[3]) * np.float32(scales[3])))
        scale = scales[2:]
    else:
        raise ExportError(f"{node.op_type} {node.name} has neither scales nor sizes")
    if out[:2] != tuple(shape[:2]):
        raise ExportError(f"{node.op_type} {node.name} resizes batch or channels")
    return out, scale


def text(value) -> str:
    return value.decode() if isinstance(value, bytes) else value


def lower_resize(node, inputs, attrs, values, shape, model_opset):
    mode = text(attrs.get("mode", "nearest"))
    if mode not in ("linear", "bilinear"):
        raise ExportError(f"{node.op_type} {node.name}: mode {mode} is not supported, only linear")

    def parameter(i):
        return values[inputs[i]] if len(inputs) > i and inputs[i] else None

    if node.op_type == "Upsample":
        # Upsample is Resize with the asymmetric transform; opset 7 has scales as an attribute.
        scales = parameter(1) if len(inputs) > 1 else np.array(attrs["scales"], np.float32)
        out, scale = resize_target(node, scales, None, shape)
        return Op("resize", [inputs[0]], node.output[0],
                  {"coordinate_mode": "asymmetric", "scale": scale}), out
    stretch = text(attrs.get("keep_aspect_ratio_policy", "stretch")) == "stretch"
    if attrs.get("antialias", 0) or "axes" in attrs or not stretch:
        raise ExportError(f"Resize {node.name}: antialias, axes and keep_aspect_ratio_policy are not supported")
    # Opset 10 Resize has no transform attribute and behaves like asymmetric.
    coordinate = text(attrs.get("coordinate_transformation_mode", "asymmetric" if model_opset < 11 else "half_pixel"))
    if coordinate not in COORDINATE_MODES:
        raise ExportError(f"Resize {node.name}: coordinate_transformation_mode {coordinate} is not supported")
    scales, sizes = (parameter(1), None) if model_opset < 11 else (parameter(2), parameter(3))
    out, scale = resize_target(node, scales, sizes, shape)
    return Op("resize", [inputs[0]], node.output[0], {"coordinate_mode": coordinate, "scale": scale}), out


def lower_node(node, inputs, values, shapes, model_opset):
    """One ONNX node as an `Op` and its output shape."""
    attrs = attributes(node)
    shape = shapes[inputs[0]]
    kind = node.op_type
    if kind == "Conv":
        return lower_conv(node, inputs, attrs, values, shape)
    if kind == "BatchNormalization":
        scale, bias, mean, var = (values[x].astype(np.float64) for x in inputs[1:5])
        return Op("batch_norm", [inputs[0]], node.output[0],
                  {"scale": scale, "bias": bias, "mean": mean, "var": var,
                   "epsilon": float(attrs.get("epsilon", 1e-5))}), shape
    if kind == "MaxPool":
        return lower_max_pool(node, inputs, attrs, shape)
    if kind in ("Resize", "Upsample"):
        return lower_resize(node, inputs, attrs, values, shape, model_opset)
    if kind == "Concat":
        if attrs.get("axis") not in (1, -3):
            raise ExportError(f"Concat {node.name}: only the channel axis is supported")
        parts = [shapes[x] for x in inputs]
        if any(p[2:] != shape[2:] for p in parts):
            raise ExportError(f"Concat {node.name}: inputs differ in size")
        return Op("concat", inputs, node.output[0]), (1, sum(p[1] for p in parts), *shape[2:])
    if kind == "Add":
        if shapes[inputs[1]] != shape:
            raise ExportError(f"Add {node.name}: broadcasting is not supported")
        return Op("add", inputs, node.output[0]), shape
    return Op(kind.lower(), [inputs[0]], node.output[0]), shape  # Relu, Sigmoid


def lower(nodes, values, input_name, input_shape, model_opset):
    """Translate ONNX nodes into `Op`s and compute every activation's shape.

    Returns the ops, the shapes and the Identity aliases (output -> source).
    """
    shapes = {input_name: input_shape}
    alias = {}
    ops = []
    for node in nodes:
        inputs = [alias.get(x, x) for x in node.input]
        activations = inputs if node.op_type in ("Concat", "Add") else inputs[:1]
        for x in activations:
            if x not in shapes:
                raise ExportError(f"{node.op_type} {node.name}: {x} is a constant, not an activation")
        if node.op_type == "Identity":
            alias[node.output[0]] = inputs[0]
            continue
        op, out = lower_node(node, inputs, values, shapes, model_opset)
        if min(out) < 1:
            raise ExportError(f"{node.op_type} {node.name} produces an empty tensor {out}")
        ops.append(op)
        shapes[op.output] = tuple(int(d) for d in out)
    return ops, shapes, alias


# --- Fusion -----------------------------------------------------------------


def fold_into_conv(ops: list[Op], output: str, kind: str, fold) -> list[Op]:
    """Remove each `kind` op whose first input is a Conv output used only there,
    after `fold(conv, op)` merged it into the Conv; `fold` returns False to keep
    the op."""
    uses = collections.Counter(x for op in ops for x in [*op.inputs, op.residual] if x)
    uses[output] += 1
    producer = {op.output: op for op in ops}
    position = {op.output: i for i, op in enumerate(ops)}

    def merge(op: Op) -> bool:
        # For Add, try the input that is computed last: the other one has to exist when it runs.
        for x in sorted(op.inputs, key=lambda x: position.get(x, -1), reverse=True):
            conv = producer.get(x)
            if conv is not None and conv.op == "conv" and uses[x] == 1 and fold(conv, op, x, position):
                conv.output = op.output
                producer[op.output] = conv
                return True
        return False

    return [op for op in ops if not (op.op == kind and merge(op))]


def fold_batch_norm(conv: Op, bn: Op, _x, _position) -> bool:
    a = bn.attrs
    gain = a["scale"] / np.sqrt(a["var"] + a["epsilon"])
    conv.weight = (conv.weight * gain[:, None, None, None]).astype(np.float32)
    conv.bias = ((conv.bias - a["mean"]) * gain + a["bias"]).astype(np.float32)
    return True


def fold_relu(conv: Op, _relu, _x, _position) -> bool:
    conv.attrs["relu"] = True
    return True


def fold_residual(conv: Op, add: Op, x: str, position: dict) -> bool:
    other = add.inputs[1] if add.inputs[0] == x else add.inputs[0]
    if conv.residual is not None or other == x or position.get(other, -1) > position[x]:
        return False
    conv.residual = other
    return True


def fuse(ops: list[Op], output: str) -> list[Op]:
    """Fold BatchNormalization, Relu and residual Adds (in that order, as they
    follow each other in U²-Net) into the Conv before them."""
    ops = fold_into_conv(ops, output, "batch_norm", fold_batch_norm)
    if any(op.op == "batch_norm" for op in ops):
        raise ExportError("a BatchNormalization does not follow a Conv")
    ops = fold_into_conv(ops, output, "relu", fold_relu)
    return fold_into_conv(ops, output, "add", fold_residual)


# --- Writing ----------------------------------------------------------------


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def write(ops: list[Op], shapes: dict, input_name: str, output: str, source: Path, out_dir: Path) -> dict:
    out_dir.mkdir(parents=True, exist_ok=True)
    ids = {input_name: 0}
    for op in ops:
        ids.setdefault(op.output, len(ids))
    tensors = [{"name": name, "shape": list(shapes[name])} for name in ids]
    offset = 0
    records = []
    weights_part = out_dir / "weights.bin.part"
    graph_part = out_dir / "graph.json.part"
    with weights_part.open("wb") as weights:
        def blob(array):
            nonlocal offset
            data = np.ascontiguousarray(array, dtype="<f4")
            weights.write(data.tobytes())
            entry = [offset, int(data.size)]
            offset += data.nbytes
            return entry

        for op in ops:
            record = {"op": op.op}
            if op.op in ("concat", "add"):
                record["inputs"] = [ids[x] for x in op.inputs]
            else:
                record["input"] = ids[op.inputs[0]]
            record["output"] = ids[op.output]
            record.update(op.attrs)
            if op.op == "conv":
                record["residual"] = ids[op.residual] if op.residual else None
                record["weight"] = blob(op.weight)
                record["bias"] = blob(op.bias)
            records.append(record)
    graph = {"format": FORMAT, "version": VERSION, "source": source.name, "sha256": sha256(source),
             "input": 0, "output": ids[output], "tensors": tensors, "ops": records}
    # One tensor or op per line: readable, and diffs stay small.
    lines = ",\n".join(f" {json.dumps(k)}: {json.dumps(v)}" for k, v in graph.items() if k not in ("tensors", "ops"))
    for key in ("tensors", "ops"):
        lines += f',\n {json.dumps(key)}: [\n  ' + ",\n  ".join(json.dumps(x) for x in graph[key]) + "\n ]"
    graph_part.write_text("{\n" + lines + "\n}\n")
    weights_part.replace(out_dir / "weights.bin")
    graph_part.replace(out_dir / "graph.json")
    return graph


def convert(onnx_path: Path, out_dir: Path, size: int | None = None, output_index: int = 0) -> dict:
    """Convert `onnx_path` into `out_dir`; returns the graph that was written."""
    import onnx

    model = onnx.load(str(onnx_path))
    input_name, input_shape = fix_input(model, size)
    if not 0 <= output_index < len(model.graph.output):
        raise ExportError(f"the model has {len(model.graph.output)} outputs, not {output_index + 1}")
    output = model.graph.output[output_index].name
    values = constants(model)
    nodes = needed_nodes(model, output, input_name, values)
    check_supported(nodes)
    evaluate_parameters(model, nodes, input_name, input_shape, values)
    ops, shapes, alias = lower(nodes, values, input_name, input_shape, opset(model))
    output = alias.get(output, output)
    if output == input_name:
        raise ExportError("the output is the input")
    return write(fuse(ops, output), shapes, input_name, output, onnx_path, out_dir)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("onnx", type=Path)
    parser.add_argument("out_dir", type=Path)
    parser.add_argument("--size", type=int, help="square input size, if the model's is dynamic")
    parser.add_argument("--output", type=int, default=0, help="index of the network output to keep")
    args = parser.parse_args()
    try:
        graph = convert(args.onnx, args.out_dir, args.size, args.output)
    except ExportError as error:
        sys.exit(f"{args.onnx}: {error}")
    kinds = collections.Counter(op["op"] for op in graph["ops"])
    print(f"{len(graph['ops'])} ops ({', '.join(f'{k} {n}' for k, n in sorted(kinds.items()))}), "
          f"{len(graph['tensors'])} tensors -> {args.out_dir}")


if __name__ == "__main__":
    main()
