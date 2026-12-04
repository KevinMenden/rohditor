"""Training and validation data for one model variant.

A variant is a license filter on the manifest's per-file `license`: the patch
arrays are shared, and each variant only indexes the patches whose source file
has an allowed license.

`SampleStream` is an endless, worker-safe stream of augmented samples; the mix
of clean (synthetic noise) and real-pair samples is set per training stage.
Validation uses photos only, so its scores stay comparable across mixes.

A batch is `(input, target, mask, real, noise, gains)`; the last two are only
used by noise-map models.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np
import torch
from torch.utils.data import IterableDataset, get_worker_info

from ..data.noise import file_noise_levels
from .samples import Sample, clean_sample, procedural_sample, real_sample
from .store import PatchArrays


def training_noise_doc(noise_doc: dict, holdout_camera: str | None) -> dict:
    """The noise parameters without the held-out camera.

    Its pairs were measured for the fit, but a pooled draw during training must
    not use that sensor's noise, or the unseen-camera test isn't unseen.
    """
    cameras = {k: v for k, v in noise_doc["cameras"].items() if k != holdout_camera}
    return {**noise_doc, "cameras": cameras}


@dataclass
class SplitData:
    """Patch arrays of one split, with the indices this variant may use."""

    clean: PatchArrays | None
    real: PatchArrays | None
    pixelshift: np.ndarray = field(default_factory=lambda: np.zeros(0, np.int64))  # clean indices, full-res truth
    binned: np.ndarray = field(default_factory=lambda: np.zeros(0, np.int64))  # clean indices, 2x2-binned truth
    real_indices: np.ndarray = field(default_factory=lambda: np.zeros(0, np.int64))
    profiles: list[str] = field(default_factory=list)  # noise profile per manifest file
    levels: dict[int, tuple[float, float]] = field(default_factory=dict)  # (K, sigma) per noisy manifest file

    @classmethod
    def load(cls, root: Path, split: str, licenses: set[str], noise_doc: dict, limit: int | None = None,
             seed: int = 0, require_levels: bool = True) -> SplitData:
        """`require_levels`: real pairs must have a noise level (noise-map models are told it). Without it, files
        lacking one get a zero level, which models without a noise map never read."""
        manifest = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
        files = manifest["files"]
        allowed = np.array([f["license"] in licenses for f in files])
        pixelshift_file = np.array([f["truth"] == "pixelshift" for f in files])
        data = cls(PatchArrays.open(root, split, "clean"), PatchArrays.open(root, split, "noisy"),
                   profiles=[f.get("noise_profile", "pooled") for f in files],
                   levels=file_noise_levels(files, noise_doc))
        rng = np.random.default_rng(seed)

        def pick(indices: np.ndarray) -> np.ndarray:
            if limit is not None and len(indices) > limit:
                indices = np.sort(rng.choice(indices, limit, replace=False))
            return indices

        if data.clean is not None:
            fi = np.asarray(data.clean.file_index)
            ok = allowed[fi]
            data.pixelshift = pick(np.flatnonzero(ok & pixelshift_file[fi]))
            data.binned = pick(np.flatnonzero(ok & ~pixelshift_file[fi]))
        if data.real is not None:
            data.real_indices = pick(np.flatnonzero(allowed[np.asarray(data.real.file_index)]))
            missing = {int(i) for i in np.asarray(data.real.file_index)[data.real_indices]} - set(data.levels)
            if missing and not require_levels:
                data.levels.update({i: (0.0, 0.0) for i in missing})
            elif missing:
                names = ", ".join(files[i]["name"] for i in sorted(missing)[:3])
                raise ValueError(f"{len(missing)} noisy files have no noise level (camera fit and estimates): {names}")
        return data

    def describe(self) -> str:
        return f"{len(self.pixelshift)} pixel-shift + {len(self.binned)} binned clean, {len(self.real_indices)} real pairs"

    def clean_sample(self, index: int, noise_doc: dict, mix: Mix, rng) -> Sample:
        c = self.clean
        profile = self.profiles[int(c.file_index[index])]
        return clean_sample(c.mosaic[index], c.rgb[index], profile, noise_doc, mix.crop, mix.exposure_min,
                            mix.noise_jitter, rng)

    def real_sample(self, index: int, mix: Mix, rng) -> Sample:
        r = self.real
        level = self.levels[int(r.file_index[index])]
        return real_sample(r.mosaic[index], r.rgb[index], r.mask[index], level, mix.crop, mix.noise_jitter, rng)


@dataclass(frozen=True)
class Mix:
    """How a stage draws samples."""

    real_fraction: float  # share of real pairs
    pixelshift_fraction: float  # share of pixel-shift patches among the clean ones
    procedural_fraction: float  # share of procedural images (hard edges, gratings) among the clean ones
    crop: int
    exposure_min: float
    noise_jitter: float = 0.0  # lognormal std of the (K, sigma) told to noise-map models


def draw(data: SplitData, mix: Mix, noise_doc: dict, rng: np.random.Generator) -> Sample:
    if len(data.real_indices) and rng.random() < mix.real_fraction:
        return data.real_sample(int(rng.choice(data.real_indices)), mix, rng)
    if rng.random() < mix.procedural_fraction:
        return procedural_sample(noise_doc, mix.crop, mix.exposure_min, mix.noise_jitter, rng)
    use_pixelshift = len(data.pixelshift) and (not len(data.binned) or rng.random() < mix.pixelshift_fraction)
    pool = data.pixelshift if use_pixelshift else data.binned
    return data.clean_sample(int(rng.choice(pool)), noise_doc, mix, rng)


def to_tensors(sample: Sample) -> tuple[torch.Tensor, ...]:
    def tensor(x: np.ndarray) -> torch.Tensor:
        return torch.from_numpy(np.ascontiguousarray(x, np.float32))

    return (tensor(sample.input), tensor(sample.target), tensor(sample.mask), torch.tensor(float(sample.real)),
            tensor(sample.noise), tensor(sample.gains))


class SampleStream(IterableDataset):
    """Endless random samples; each loader worker gets its own seed."""

    def __init__(self, data: SplitData, mix: Mix, noise_doc: dict, seed: int):
        self.data, self.mix, self.noise_doc, self.seed = data, mix, noise_doc, seed

    def __iter__(self):
        info = get_worker_info()
        worker = info.id if info is not None else 0
        rng = np.random.default_rng([self.seed, worker])
        while True:
            yield to_tensors(draw(self.data, self.mix, self.noise_doc, rng))


def fixed_samples(data: SplitData, mix: Mix, noise_doc: dict, n_clean: int, n_real: int, seed: int) -> list[tuple]:
    """A deterministic validation set: the same patches, noise and gains on every call.
    Pass a `mix` without noise jitter, so noise-map models are scored on the true level."""
    rng = np.random.default_rng(seed)
    clean = np.concatenate([data.pixelshift, data.binned])
    clean = rng.choice(clean, min(n_clean, len(clean)), replace=False) if len(clean) else clean
    real = data.real_indices
    real = rng.choice(real, min(n_real, len(real)), replace=False) if len(real) else real
    samples = [to_tensors(data.clean_sample(int(i), noise_doc, mix, np.random.default_rng([seed, int(i)]))) for i in clean]
    samples += [to_tensors(data.real_sample(int(i), mix, np.random.default_rng([seed, 1, int(i)]))) for i in real]
    return samples
