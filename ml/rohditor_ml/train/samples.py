"""Building one training sample from a stored patch.

Clean patches (synthetic noise), in the order that matters physically:

1. phase-safe geometry and crop (first, so row noise stays row noise);
2. a random downward exposure scale, so nothing exceeds saturation;
3. synthetic noise from the patch's noise profile, in sensor space;
4. random white-balance gains, applied to input and target;
5. packing to `[R, G1, G2, B]`.

Procedural images (`procedural`) are drawn white balanced, so their camera
mosaic is the image divided by the gains; from there they take steps 2 to 5.

Real pairs (RawNIND noisy shots) already carry real noise: they get the same
geometry and white balance, and keep their validity mask.

Every sample is `(input [4, c/2, c/2], target [3, c, c], mask [1, c, c], real)`
plus what a noise-map model is told: the noise level `(K, sigma)` (the drawn
synthetic one, or the camera/ISO level of a real pair, both with lognormal
jitter) and the white-balance gains `[R, G, B]`.
"""

from __future__ import annotations

from dataclasses import dataclass

import numpy as np

from ..data.bayer import mosaic_from_rgb, pack
from ..data.noise import POOLED, apply_noise, params_for, sample_noise
from .augment import (
    apply_geometry,
    jitter_level,
    packed_gains,
    random_exposure,
    random_gains,
    random_geometry,
)
from .procedural import procedural_rgb


@dataclass(frozen=True)
class Sample:
    input: np.ndarray
    target: np.ndarray
    mask: np.ndarray
    real: bool
    noise: np.ndarray  # [2] (K, sigma), jittered
    gains: np.ndarray  # [3]


def _with_noise(mosaic: np.ndarray, target: np.ndarray, gains: np.ndarray, profile: str, noise_doc: dict,
                exposure_min: float, jitter: float, rng: np.random.Generator) -> Sample:
    """Steps 2 to 5 for a clean camera-space mosaic and its unbalanced target."""
    scale = random_exposure(rng, exposure_min)
    # The noise is added after the exposure scale, so K and sigma are as drawn.
    level = sample_noise(params_for(profile, noise_doc, rng), rng)
    noisy = apply_noise(mosaic * scale, level, rng)
    return Sample(
        input=pack(noisy) * packed_gains(gains),
        target=target * scale * gains[:, None, None],
        mask=np.ones((1, *target.shape[1:]), np.float32),
        real=False,
        noise=jitter_level((level.k, level.sigma), jitter, rng),
        gains=gains,
    )


def clean_sample(mosaic, rgb, profile: str, noise_doc: dict, crop: int, exposure_min: float, jitter: float,
                 rng: np.random.Generator) -> Sample:
    g = random_geometry(rng, mosaic.shape[-1], crop)
    mosaic = apply_geometry(np.asarray(mosaic, np.float32), g)
    target = apply_geometry(np.asarray(rgb, np.float32), g)
    return _with_noise(mosaic, target, random_gains(rng), profile, noise_doc, exposure_min, jitter, rng)


def procedural_sample(noise_doc: dict, crop: int, exposure_min: float, jitter: float,
                      rng: np.random.Generator) -> Sample:
    """A procedural image with the noise of a random fitted camera."""
    gains = random_gains(rng)
    target = procedural_rgb(rng, crop) / gains[:, None, None]
    return _with_noise(mosaic_from_rgb(target), target, gains, POOLED, noise_doc, exposure_min, jitter, rng)


def real_sample(mosaic, rgb, mask, level: tuple[float, float], crop: int, jitter: float,
                rng: np.random.Generator) -> Sample:
    g = random_geometry(rng, mosaic.shape[-1], crop)
    gains = random_gains(rng)
    return Sample(
        input=pack(apply_geometry(np.asarray(mosaic, np.float32), g)) * packed_gains(gains),
        target=apply_geometry(np.asarray(rgb, np.float32), g) * gains[:, None, None],
        mask=apply_geometry(np.asarray(mask, np.float32), g)[None],
        real=True,
        noise=jitter_level(level, jitter, rng),
        gains=gains,
    )
