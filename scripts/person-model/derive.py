"""Makes the person models from the published YOLOX-tiny.

usage: derive.py <yolox_tiny.onnx> <pictures> <float output> <int8 output>

The network is convolutional, so it runs at 512x320 with the same weights; only
the sizes written into the file change. The int8 version takes the ranges of its
values from the pictures.
"""

import os
import sys
import tempfile

import numpy as np
import onnx
from onnx import numpy_helper, version_converter
from onnxruntime.quantization import (
    CalibrationDataReader,
    CalibrationMethod,
    QuantFormat,
    QuantType,
    quantize_static,
)
from onnxruntime.quantization.shape_inference import quant_pre_process
from PIL import Image

WIDTH, HEIGHT = 512, 320
STRIDES = (8, 16, 32)
# Every picture is seen as it is, dim and very dim, as at night.
GAINS = (1.0, 0.6, 0.3)


def cells(w, h):
    return sum((w // s) * (h // s) for s in STRIDES)


def free_last(a):
    """A reshape target that takes its last dimension from the data."""
    b = a.copy()
    if not (b == -1).any():
        b[-1] = -1
    return b


def reshape(source):
    model = version_converter.convert_version(onnx.load(source), 17)
    graph = model.graph
    shape = graph.input[0].type.tensor_type.shape.dim
    before = cells(shape[3].dim_value, shape[2].dim_value)
    shape[2].dim_value, shape[3].dim_value = HEIGHT, WIDTH
    targets = {n.input[1] for n in graph.node if n.op_type == "Reshape"}
    for t in graph.initializer:
        if t.name in targets:
            t.CopyFrom(numpy_helper.from_array(free_last(numpy_helper.to_array(t)), t.name))
    for n in graph.node:
        if n.op_type == "Constant" and n.output[0] in targets:
            value = n.attribute[0].t
            value.CopyFrom(numpy_helper.from_array(free_last(numpy_helper.to_array(value))))
    del graph.value_info[:]
    for o in graph.output:
        for d in o.type.tensor_type.shape.dim:
            if d.dim_value == before:
                d.dim_value = cells(WIDTH, HEIGHT)
    model = onnx.shape_inference.infer_shapes(model)
    onnx.checker.check_model(model)
    return model


class Pictures(CalibrationDataReader):
    def __init__(self, directory, name):
        files = sorted(f for f in os.listdir(directory) if f.endswith(".jpg"))
        assert files, f"no pictures in {directory}"
        self.inputs = (
            {name: self.tensor(os.path.join(directory, f), g)} for f in files for g in GAINS
        )

    @staticmethod
    def tensor(file, gain):
        """The input the product makes: BGR, top left, grey padding."""
        image = Image.open(file).convert("RGB")
        scale = min(WIDTH / image.width, HEIGHT / image.height)
        size = int(image.width * scale), int(image.height * scale)
        small = np.asarray(image.resize(size, Image.Resampling.BILINEAR), np.float32)
        x = np.full((HEIGHT, WIDTH, 3), 114, np.float32)
        x[: size[1], : size[0]] = np.floor(small[:, :, ::-1] * gain)
        return x.transpose(2, 0, 1)[None]

    def get_next(self):
        return next(self.inputs, None)


def head(graph):
    """The last convolutions and all after them. They stay in float, because
    boxes and scores share one tensor there and need different ranges."""
    made_by = {o: n for n in graph.node for o in n.output}
    found, todo = set(), [o.name for o in graph.output]
    while todo:
        n = made_by.get(todo.pop())
        if n is None or n.name in found:
            continue
        found.add(n.name)
        if n.op_type != "Conv":
            todo += n.input
    return sorted(found)


def main(source, pictures, as_float, as_int8):
    onnx.save(reshape(source), as_float)
    with tempfile.TemporaryDirectory() as d:
        ready = os.path.join(d, "ready.onnx")
        quant_pre_process(as_float, ready, skip_symbolic_shape=True)
        graph = onnx.load(ready).graph
        quantize_static(
            ready,
            as_int8,
            Pictures(pictures, graph.input[0].name),
            quant_format=QuantFormat.QDQ,
            per_channel=True,
            activation_type=QuantType.QUInt8,
            weight_type=QuantType.QInt8,
            calibrate_method=CalibrationMethod.MinMax,
            nodes_to_exclude=head(graph),
            extra_options={"CalibMovingAverage": True},
        )


main(*sys.argv[1:])
