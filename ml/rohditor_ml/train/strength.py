"""Denoise strength `a` (#253): 1 is fully denoised, 0 keeps all of the noise.

The target at strength `a` keeps the sharp truth and only puts part of the grain
back: `truth + (1 - a) * bilinear(noise)`, where `noise` is the packed, balanced
residual `noisy - clean`. Unlike a blend with a classic demosaic, nothing but
noise comes back at low `a`.

`add_back` is the same formula with a network's own estimate in place of the
clean mosaic, which needs no retraining (baseline A' of the issue).

All images are balanced: packed mosaics `[B, 4, H/2, W/2]`, RGB `[B, 3, H, W]`.
"""

from __future__ import annotations

import torch

from .model import BilinearDemosaic


def _amount(a: float | torch.Tensor, like: torch.Tensor) -> torch.Tensor:
    """`1 - a` as a scalar or per-sample `[B, 1, 1, 1]` tensor."""
    a = torch.as_tensor(a, dtype=like.dtype, device=like.device)
    return (1 - a).reshape(-1, 1, 1, 1) if a.ndim else 1 - a


def pack_rgb(rgb: torch.Tensor) -> torch.Tensor:
    """Sample `[B, 3, H, W]` RGB through the RGGB filter, packed to `[B, 4, H/2, W/2]`."""
    return torch.stack([rgb[:, 0, 0::2, 0::2], rgb[:, 1, 0::2, 1::2], rgb[:, 1, 1::2, 0::2], rgb[:, 2, 1::2, 1::2]], dim=1)


def strength_target(target: torch.Tensor, residual: torch.Tensor, a: float | torch.Tensor,
                    bilinear: BilinearDemosaic) -> torch.Tensor:
    """The target at strength `a`, from the clean target and the packed noise residual."""
    return target + _amount(a, target) * bilinear(residual)


def add_back(output: torch.Tensor, packed: torch.Tensor, a: float | torch.Tensor,
             bilinear: BilinearDemosaic) -> torch.Tensor:
    """A fully denoised output with part of the input's grain put back: the residual
    is the input minus the output sampled at the photosites."""
    return strength_target(output, packed - pack_rgb(output), a, bilinear)
