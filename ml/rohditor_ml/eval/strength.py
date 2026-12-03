"""Denoise strength without retraining: the baselines a strength-conditioned model
has to beat (#253).

At strength `a` (1: fully denoised, 0: all noise kept) the target is the truth
plus `(1 - a)` times the bilinear-demosaiced synthetic noise (`train.strength`),
so only cases with a clean mosaic (the synthetic sets and the charts) are scored.
Each network is run once at full strength, `f`, and turned into:

* `A`, `<net> blend-rcd`: `a f + (1 - a) RCD`, the plain blend with a classic demosaic;
* `A'`, `<net> add-back`: `f + (1 - a) bilinear(x - mosaic(f))`, the target's
  formula with the network's estimate in place of the clean image.

Both equal `f` at `a = 1`.
"""

from __future__ import annotations

from collections import defaultdict
from pathlib import Path

import numpy as np
import torch

from ..data.bayer import pack
from ..train.augment import packed_gains
from ..train.model import BilinearDemosaic
from ..train.strength import add_back, strength_target
from .crops import exposure_for, save_strip
from .metrics import scores
from .report import METRICS
from .sets import Case, tier_key

STRENGTHS = (0.0, 0.25, 0.5, 0.75, 1.0)
CROP_STRENGTHS = (0.0, 0.5)
BLEND, ADD_BACK = "blend-rcd", "add-back"


def _balanced_packed(cases: list[Case], mosaics: list[np.ndarray]) -> torch.Tensor:
    return torch.from_numpy(np.stack([pack(m) * packed_gains(c.gains) for c, m in zip(cases, mosaics, strict=True)]))


def evaluate_strength(cases: list[Case], networks: list, rcd, strengths=STRENGTHS,
                      crop_dir: Path | None = None) -> list[dict]:
    """Score A and A' of every network at every strength; one row per case, method and `a`.

    With `crop_dir`, the first case of each set and tier also gets a strip at each
    of `CROP_STRENGTHS`: both baselines and the target.
    """
    bilinear = BilinearDemosaic()
    groups = defaultdict(list)
    for case in cases:
        if case.clean_mosaic is not None:
            groups[(case.set, case.tier)].append(case)
    rows = []
    for (set_name, tier), group in sorted(groups.items(), key=lambda kv: (kv[0][0], tier_key(kv[0][1]))):
        print(f"  strength {set_name} / {tier}: {len(group)} cases")
        mosaics = np.stack([c.mosaic for c in group])
        gains = np.stack([c.gains for c in group])
        noise = np.array([c.noise for c in group], np.float32)
        packed = _balanced_packed(group, list(mosaics))
        residual = packed - _balanced_packed(group, [c.clean_mosaic for c in group])
        targets = torch.from_numpy(np.stack([c.target for c in group]))
        reference = torch.from_numpy(rcd.run(mosaics, gains, noise))
        first_outputs, first_targets = {}, {}  # of the first case, for its crops
        for network in networks:
            full = torch.from_numpy(network.run(mosaics, gains, noise))
            for a in strengths:
                target = strength_target(targets, residual, a, bilinear)
                first_targets[a] = target[0].numpy()
                for method, output in ((f"{network.name} {BLEND}", a * full + (1 - a) * reference),
                                       (f"{network.name} {ADD_BACK}", add_back(full, packed, a, bilinear))):
                    first_outputs[(method, a)] = output[0].numpy()
                    for case, out, t in zip(group, output.numpy(), target.numpy(), strict=True):
                        rows.append({"set": set_name, "tier": tier, "id": case.id, "method": method, "a": a,
                                     **scores(out, t, case.mask, case.binned)})
        if crop_dir is not None:
            _save_crops(crop_dir, group[0], first_outputs, first_targets)
    return rows


def _save_crops(crop_dir: Path, case: Case, outputs: dict, targets: dict) -> None:
    for a in CROP_STRENGTHS:
        if a not in targets:
            continue
        panels = [(f"{method} a={a:g}", out) for (method, b), out in outputs.items() if b == a]
        panels.append((f"target a={a:g}", targets[a]))
        save_strip(crop_dir / f"{case.set}_{case.tier}_{case.id}_a{a:g}.png", panels, exposure_for(case.target))


def aggregate_strength(rows: list[dict]) -> dict[tuple[str, str, str, float], dict]:
    """Mean of every metric per (set, tier, method, a), plus the case count."""
    groups = defaultdict(list)
    for row in rows:
        groups[(row["set"], row["tier"], row["method"], row["a"])].append(row)
    return {key: {"n": len(g), **{m: float(np.mean([r[m] for r in g])) for m in METRICS}} for key, g in groups.items()}


def strength_markdown(table: dict) -> str:
    """One table per set: a row per method and strength, a column per tier."""
    lines = ["# Denoise strength baselines", "",
             "PSNR dB linear / display against the target at strength `a` "
             "(truth + (1 - a) x bilinear-demosaiced synthetic noise).", ""]
    for set_name in sorted({k[0] for k in table}):
        keys = [k for k in table if k[0] == set_name]
        tiers = sorted({k[1] for k in keys}, key=tier_key)
        methods = sorted({k[2] for k in keys})
        strengths = sorted({k[3] for k in keys})
        lines += [f"## {set_name}", "", "| method | a | " + " | ".join(tiers) + " |", "|---|---|" + "---|" * len(tiers)]
        for method in methods:
            for a in strengths:
                cells = []
                for tier in tiers:
                    v = table.get((set_name, tier, method, a))
                    cells.append(f"{v['psnr']:.2f} / {v['psnr_display']:.2f}" if v else "")
                lines.append(f"| {method} | {a:g} | " + " | ".join(cells) + " |")
        lines.append("")
    return "\n".join(lines) + "\n"
