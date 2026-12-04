"""The noise level `(K, sigma)` of a real noisy file, from the manifest's per-pair estimates.

A noise-map model (#253) is told the level a file was shot at. At inference
that comes from the camera and ISO, not from a fit to the shot itself, so a real
pair gets the same: the median shot gain `K` of its camera's pairs at that ISO
(log-log interpolated between the measured ISOs) and the read noise of the
camera's fitted curve at that `K`. The per-pair estimates are a check of the
fit, not an input.
"""

from __future__ import annotations

from collections import defaultdict

import numpy as np

from .model import NoiseParams


def measured_k(files: list[dict], camera: str) -> dict[float, float]:
    """Median shot-noise gain K per ISO from the camera's real pairs (manifest noise estimates)."""
    by_iso: dict[float, list[float]] = defaultdict(list)
    for record in files:
        estimate = record.get("noise_estimate")
        # A failed fit (k <= 0) would make the log-log table NaN for the whole camera.
        if record["camera"] == camera and estimate and estimate["k"] > 0:
            by_iso[estimate["iso"]].append(estimate["k"])
    return {iso: float(np.median(ks)) for iso, ks in sorted(by_iso.items())}


def k_at_iso(k_by_iso: dict[float, float], iso: float) -> float:
    """K at `iso`, log-log between the measured ISOs and held constant beyond them."""
    isos, ks = np.log(list(k_by_iso)), np.log(list(k_by_iso.values()))
    return float(np.exp(np.interp(np.log(iso), isos, ks)))


def file_noise_levels(files: list[dict], noise_doc: dict) -> dict[int, tuple[float, float]]:
    """`(K, sigma)` per manifest file index, for every noisy file whose camera has a fit."""
    levels: dict[int, tuple[float, float]] = {}
    tables: dict[str, dict[float, float]] = {}
    for index, record in enumerate(files):
        camera = record.get("camera")
        if record.get("role") != "noisy" or camera not in noise_doc["cameras"] or not record.get("iso"):
            continue
        if camera not in tables:
            tables[camera] = measured_k(files, camera)
        if not tables[camera]:
            continue
        k = k_at_iso(tables[camera], record["iso"])
        sigma = float(np.exp(NoiseParams.from_dict(noise_doc["cameras"][camera]).log_sigma(np.log(k))))
        levels[index] = (k, sigma)
    return levels
