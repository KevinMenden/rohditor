"""The default AI upscale model (#423): Real-ESRGAN `realesr-general-x4v3` as ONNX.

Nothing here is trained by us. `srvgg.py` reads the upstream PyTorch checkpoint without PyTorch
and builds the network as an ONNX graph; `export.py` downloads the pinned checkpoint, builds and
checks the graph and writes it. The weights are never committed or bundled: the app downloads the
exported file from a release of this repository (see `ml/upscale.md`).
"""
