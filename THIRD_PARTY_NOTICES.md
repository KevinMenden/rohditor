# Third-party notices

The desktop packages contain the license texts of all the libraries in them, in
`THIRD_PARTY_LICENSES.txt` (written by `scripts/third-party-licenses.sh`).

## AMaZE and RCD demosaicing (RawTherapee, darktable)

The AMaZE and RCD demosaic algorithms are ports of GPL-3.0-or-later code. The
derived files carry the upstream notices at the top.

- AMaZE (`crates/demosaic/src/amaze/`, `crates/gpu/src/sensor/amaze/*.wgsl`)
  is derived from RawTherapee 5.13 `rtengine/amaze_demosaic_RT.cc`,
  copyright (c) 2008-2010 Emil Martinec, optimized by Ingo Weyrich,
  incorporating ideas of Luis Sanz Rodrigues and Paul Lee; see
  <https://github.com/RawTherapee/RawTherapee>.
- RCD (`crates/demosaic/src/rcd.rs`, `crates/demosaic/src/rcd_stages.rs`,
  `crates/gpu/src/sensor/rcd/rcd.wgsl`) is derived from RawTherapee
  `rtengine/rcd_demosaic.cc`, Copyright (c) 2017-2020 Luis Sanz Rodriguez and
  Ingo Weyrich, and darktable `src/iop/demosaicing/rcd.c`, Copyright (C)
  2010-2026 darktable developers; original code from
  <https://github.com/LuisSR/RCD-Demosaicing>. See
  <https://github.com/darktable-org/darktable>.

Both are distributed with Rohditor under the GNU General Public License,
version 3 or later (see `LICENSE`).

## Lightroom conversion formulas (darktable, RawTherapee)

`crates/lightroom-preset` converts Lightroom presets. Two of its formulas are ports of
GPL-3.0-or-later code from darktable `src/develop/lightroom.c`, Copyright (C) 2013-2026
darktable developers (<https://github.com/darktable-org/darktable>): the curve set with four
sliders (`src/convert/parametric.rs`), which follows RawTherapee's `rtengine/diagonalcurves.cc`
(<https://github.com/RawTherapee/RawTherapee>), and the strength of a darkening vignette
(`src/convert/effects.rs`). They are distributed under the GNU General Public License, version 3
or later (see `LICENSE`).

## rawler 0.7.2

Rohditor decodes camera RAW files with the `rawler` crate, version 0.7.2, from
the dnglab project (authors Daniel Vogelbacher and Pedro Côrte-Real). It is
licensed under the GNU Lesser General Public License, version 2.1, and is
linked into the Rohditor binaries, whose complete source is available under
GPL-3.0-or-later. The source and license text are available at
<https://github.com/dnglab/dnglab>.

## JPEG XL (libjxl, jpegxl-rs, jxl-rs)

Rohditor stores smart previews as JPEG XL. The desktop app and the command line write them with
libjxl, copyright (c) the JPEG XL Project Authors, licensed under the BSD 3-Clause License
(<https://github.com/libjxl/libjxl>), through the `jpegxl-rs` crate, licensed under
GPL-3.0-or-later (<https://github.com/inflation/jpegxl-rs>). All apps read them with the `jxl`
crate, copyright (c) the JPEG XL Project Authors, licensed under the BSD 3-Clause License
(<https://github.com/libjxl/jxl-rs>).

libjxl is linked statically, together with these libraries that its source contains:

- Highway, copyright (c) the Highway Project Authors, under the Apache License 2.0 or the BSD
  3-Clause License (<https://github.com/google/highway>)
- Brotli, copyright (c) 2009, 2010, 2013-2016 by the Brotli Authors, under the MIT License
  (<https://github.com/google/brotli>)
- skcms, copyright (c) 2018 Google Inc., under the BSD 3-Clause License
  (<https://skia.googlesource.com/skcms>)

## JPEG (jpeg-encoder)

On x86-64 (Linux and Windows), Rohditor writes the JPEG files of an export up to quality 95 with
the `jpeg-encoder` crate, copyright (c) Volker Ströbel, licensed under MIT OR Apache-2.0
(<https://github.com/vstroebel/jpeg-encoder>). Its forward DCT is ported from mozjpeg and falls
under the license of the Independent JPEG Group (IJG), copyright (C) 1991-2020, Thomas G. Lane,
Guido Vollbeding: this software is based in part on the work of the Independent JPEG Group.

## lensfun-rs 0.7.0

Rohditor uses the pure-Rust `lensfun` crate, version 0.7.0, for Lensfun
profile matching and calibration models. The crate's code is licensed under
the GNU Lesser General Public License, version 3.0 or later. The bundled
Lensfun XML database is licensed under the Creative Commons Attribution-
ShareAlike 3.0 Unported license.

The crate and its bundled-data attribution are available at
<https://github.com/vdavid/lensfun-rs>. The complete license texts and the
upstream contributor notices are included in the dependency's `NOTICE`,
`LICENSE-LGPL-3.0`, and `LICENSE-GPL-3.0` files.

## ONNX Runtime 1.31 (via `ort` 2.0.0-rc.15)

The neural demosaic runs on Microsoft's ONNX Runtime, which the `ort` crate
downloads as a prebuilt library at build time and links into the Rohditor
binaries. ONNX Runtime is licensed under the MIT License, Copyright (c)
Microsoft Corporation; `ort` is licensed under MIT OR Apache-2.0. Sources and
license texts are available at <https://github.com/microsoft/onnxruntime> and
<https://github.com/pykeio/ort>.

GPU inference uses ONNX Runtime's WebGPU provider, built on Google's Dawn,
which is distributed next to the binaries as `libwebgpu_dawn.so` (Linux),
`libwebgpu_dawn.dylib` (macOS) or `webgpu_dawn.dll` (Windows). Dawn is
licensed under the BSD 3-Clause License, Copyright 2017-2023 The Dawn & Tint
Authors; see <https://dawn.googlesource.com/dawn>. On Windows, Dawn compiles
shaders with Microsoft's DirectX Shader Compiler (`dxcompiler.dll`), licensed
under the University of Illinois/NCSA Open Source License; see
<https://github.com/microsoft/DirectXShaderCompiler>.

The neural demosaic model itself is not part of the binaries. It is installed
separately (`rohditor-cli model install <FILE>`); its weights license and the
attribution of its training data are recorded in the model's `model.json`.

## GPUI

The desktop app (`apps/desktop`) uses GPUI from Zed Industries, licensed under
the Apache License, Version 2.0; see <https://github.com/zed-industries/gpui>.
`apps/desktop/vendor/gpui_renderer_wgpu` is a modified copy of its wgpu renderer. The
changes are marked `ROHDITOR`, and the license text is included there as
`LICENSE-APACHE`. The agent skills `.agents/skills/gpui-test` and
`.agents/skills/gpui-bench` are copied unchanged from the same repository under
the same license.

## Real-ESRGAN `realesr-general-x4v3` (default AI upscale model)

The app can download an AI upscale model: the weights of Real-ESRGAN's
`realesr-general-x4v3`, converted to ONNX by `ml/rohditor_ml/upscale`. They are
not part of the Rohditor source or its packages; they are attached to a
`models-<n>` release of this repository and fetched only when the user presses
Download in Settings. The source is <https://github.com/xinntao/Real-ESRGAN>
(paper: <https://arxiv.org/abs/2107.10833>), licensed under the BSD 3-Clause
License:

> Copyright (c) 2021, Xintao Wang
> All rights reserved.
>
> Redistribution and use in source and binary forms, with or without
> modification, are permitted provided that the following conditions are met:
>
> 1. Redistributions of source code must retain the above copyright notice, this
>    list of conditions and the following disclaimer.
> 2. Redistributions in binary form must reproduce the above copyright notice,
>    this list of conditions and the following disclaimer in the documentation
>    and/or other materials provided with the distribution.
> 3. Neither the name of the copyright holder nor the names of its contributors
>    may be used to endorse or promote products derived from this software
>    without specific prior written permission.
>
> THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
> AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
> IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
> DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
> FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
> DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
> SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
> CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
> OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
> OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
