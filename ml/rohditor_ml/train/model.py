"""The v1 joint demosaic + denoise U-Net.

Input is the contract's packed, white-balanced mosaic `[B, 4, H/2, W/2]`
(`[R, G1, G2, B]`); output is balanced linear RGB `[B, 3, H, W]`.

Layout: a 3-level U-Net on the half-resolution packed planes (two 3x3
convolutions per level, LeakyReLU(0.2), 2x2 max-pool down, bilinear upsample +
3x3 convolution up, skips by concatenation), then a 12-channel head and
`PixelShuffle(2)` to full resolution. A fixed bilinear demosaic of the input is
added at the end, so the network only learns the correction.

With `noise_map=True` (#253) the network is also told how noisy the file is:
the scalars `noise = [K, sigma]` (the sensor's `Var(y) = K x + sigma^2`, in
contract units) and the white-balance `gains = [R, G, B]` become a fixed
per-photosite noise map (`NoiseMap`), concatenated to the input planes.

Only convolution, LeakyReLU, max-pool, upsample, concatenation, PixelShuffle and
(for the fixed bilinear branch) reflect padding are used, so the model can later
be ported to shaders. No normalisation layers, no attention.
"""

from __future__ import annotations

import torch
import torch.nn.functional as F
from torch import nn

DEFAULT_CHANNELS = (32, 64, 128, 256)
# The noise map is log(sigma) shifted and scaled to about unit range: across the
# fitted cameras, log(sigma) runs from about -9.7 (base-ISO read noise) to about
# -1.5 (shot noise of a bright, strongly balanced channel at the top ISO).
LOG_SIGMA_CENTER = -6.0
LOG_SIGMA_SCALE = 2.0


def _conv(cin: int, cout: int) -> nn.Sequential:
    return nn.Sequential(nn.Conv2d(cin, cout, 3, padding=1), nn.LeakyReLU(0.2))


def _block(cin: int, cout: int) -> nn.Sequential:
    return nn.Sequential(_conv(cin, cout), _conv(cout, cout))


class BilinearDemosaic(nn.Module):
    """Fixed (non-trained) bilinear demosaic of a packed RGGB mosaic.

    The packed channels are scattered into three sparse colour planes (a fixed
    1x1 convolution, then `PixelShuffle(2)`, whose sub-pixel order is exactly
    R, G1, G2, B), which a 3x3 depthwise kernel per colour fills in. Reflect
    padding keeps the CFA phase at the border (pixel -1 mirrors pixel 1).
    """

    def __init__(self):
        super().__init__()
        # Output channel `colour * 4 + subpixel` takes packed channel `subpixel`
        # when that photosite has that colour.
        scatter = torch.zeros(12, 4, 1, 1)
        for subpixel, colour in enumerate((0, 1, 1, 2)):
            scatter[colour * 4 + subpixel, subpixel] = 1.0
        rb = torch.tensor([[1.0, 2.0, 1.0], [2.0, 4.0, 2.0], [1.0, 2.0, 1.0]]) / 4
        g = torch.tensor([[0.0, 1.0, 0.0], [1.0, 4.0, 1.0], [0.0, 1.0, 0.0]]) / 4
        self.register_buffer("scatter", scatter, persistent=False)
        self.register_buffer("kernel", torch.stack([rb, g, rb])[:, None], persistent=False)

    def forward(self, packed: torch.Tensor) -> torch.Tensor:
        sparse = F.pixel_shuffle(F.conv2d(packed, self.scatter), 2)
        return F.conv2d(F.pad(sparse, (1, 1, 1, 1), mode="reflect"), self.kernel, groups=3)


class NoiseMap(nn.Module):
    """Fixed (non-trained) noise level per packed photosite, FFDNet-style.

    A balanced value `y_b = g y` has `Var(y_b) = g K x_b + g^2 sigma^2`, where
    `x_b` is its clean balanced value. That is estimated by a 3x3 mean of the
    same plane, so little of the noise itself leaks into the map; negative means
    (black-level undershoot) get read noise only. Output: `[B, 4, H/2, W/2]`
    encoded `log(sigma_c)`.
    """

    def __init__(self):
        super().__init__()
        self.register_buffer("box", torch.full((4, 1, 3, 3), 1.0 / 9.0), persistent=False)

    def forward(self, packed: torch.Tensor, noise: torch.Tensor, gains: torch.Tensor) -> torch.Tensor:
        # Always fp32, so bf16 training sees the same map as the fp32 ONNX export and eval.
        with torch.autocast(packed.device.type, enabled=False):
            return self._map(packed.float(), noise.float(), gains.float())

    def _map(self, packed: torch.Tensor, noise: torch.Tensor, gains: torch.Tensor) -> torch.Tensor:
        mean = F.conv2d(F.pad(packed, (1, 1, 1, 1), mode="reflect"), self.box, groups=4)
        g = torch.stack([gains[:, 0], gains[:, 1], gains[:, 1], gains[:, 2]], dim=1)[:, :, None, None]
        k, sigma = noise[:, 0, None, None, None], noise[:, 1, None, None, None]
        variance = g * k * mean.clamp_min(0.0) + (g * sigma) ** 2
        # The floor only guards a zero sigma (log(0)); real read noise is far above it.
        return (0.5 * torch.log(variance.clamp_min(1e-20)) - LOG_SIGMA_CENTER) / LOG_SIGMA_SCALE


class UNet(nn.Module):
    def __init__(self, channels: tuple[int, ...] = DEFAULT_CHANNELS, noise_map: bool = False):
        super().__init__()
        self.noise_map = NoiseMap() if noise_map else None
        self.encoders = nn.ModuleList()
        cin = 8 if noise_map else 4
        for cout in channels:
            self.encoders.append(_block(cin, cout))
            cin = cout
        self.pool = nn.MaxPool2d(2)
        self.ups = nn.ModuleList()
        self.decoders = nn.ModuleList()
        for cout in reversed(channels[:-1]):
            self.ups.append(nn.Sequential(nn.Upsample(scale_factor=2, mode="bilinear"), _conv(cin, cout)))
            self.decoders.append(_block(2 * cout, cout))
            cin = cout
        self.head = nn.Conv2d(cin, 12, 3, padding=1)
        self.shuffle = nn.PixelShuffle(2)
        self.bilinear = BilinearDemosaic()
        # Start as the bilinear demosaic: the correction begins at exactly zero.
        nn.init.zeros_(self.head.weight)
        nn.init.zeros_(self.head.bias)

    @property
    def size_multiple(self) -> int:
        """Full-resolution H and W must be multiples of this (2 for packing, 2 per pool)."""
        return 2 ** len(self.encoders)

    def example_inputs(self, height: int, width: int, device: torch.device | str = "cpu") -> tuple[torch.Tensor, ...]:
        """Zero inputs for a full-resolution `height` x `width` image: the packed mosaic,
        plus a typical noise level and white balance when the model has a noise map."""
        packed = torch.zeros(1, 4, height // 2, width // 2, device=device)
        if self.noise_map is None:
            return (packed,)
        noise = torch.tensor([[1e-3, 1e-3]], device=device)
        gains = torch.tensor([[2.0, 1.0, 1.5]], device=device)
        return packed, noise, gains

    def forward(self, packed: torch.Tensor, noise: torch.Tensor | None = None,
                gains: torch.Tensor | None = None) -> torch.Tensor:
        skips = []
        x = packed if self.noise_map is None else torch.cat([packed, self.noise_map(packed, noise, gains)], dim=1)
        for i, encoder in enumerate(self.encoders):
            if i:
                x = self.pool(x)
            x = encoder(x)
            skips.append(x)
        for up, decoder, skip in zip(self.ups, self.decoders, reversed(skips[:-1]), strict=True):
            x = decoder(torch.cat([up(x), skip], dim=1))
        return self.shuffle(self.head(x)) + self.bilinear(packed)


def parameter_count(model: nn.Module) -> int:
    return sum(p.numel() for p in model.parameters())


def macs_per_megapixel(model: UNet, size: int = 256) -> float:
    """Multiply-accumulates per output megapixel, counted over every convolution.

    Measured on a `size`-square output with forward hooks; the model is fully
    convolutional, so the per-pixel cost is the same at any size (upsampling and
    pooling are not counted).
    """
    total = 0

    def hook(module: nn.Conv2d, _inputs, output: torch.Tensor) -> None:
        nonlocal total
        kh, kw = module.kernel_size
        total += output.numel() * (module.in_channels // module.groups) * kh * kw

    handles = [m.register_forward_hook(hook) for m in model.modules() if isinstance(m, nn.Conv2d)]
    try:
        with torch.no_grad():
            model(*model.example_inputs(size, size, next(model.parameters()).device))
    finally:
        for handle in handles:
            handle.remove()
    return total / (size * size / 1e6)
