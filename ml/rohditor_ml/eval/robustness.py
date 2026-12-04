"""How a noise-map network copes with a wrong noise level (#253).

At inference the level comes from a per-camera table or an estimator, so it
will be off. Each noise-map network is run at full strength with the level
scaled by `FACTORS`: `K` by `f^2` and `sigma` by `f`, so the noise map's
`sigma_c` is exactly `f` times the true one. Scores are against the usual
targets; degradation should be graceful.
"""

from __future__ import annotations

from collections import defaultdict

import numpy as np

from .metrics import scores
from .report import aggregate, sweep_markdown
from .sets import Case, tier_key

FACTORS = (0.5, 0.7, 1.0, 1.4, 2.0)
SETS = ("pixelshift_sweep", "real_pairs", "unseen_camera_synthetic", "unseen_camera_real")


def scaled_levels(noise: np.ndarray, factor: float) -> np.ndarray:
    """`[N, 2]` levels `(K, sigma)` with the noise std scaled by `factor`."""
    return (noise * np.array([factor**2, factor], np.float32)).astype(np.float32)


def evaluate_robustness(cases: list[Case], networks: list, factors=FACTORS) -> list[dict]:
    """One row per case, noise-map network and factor."""
    networks = [n for n in networks if n.needs_noise]
    groups = defaultdict(list)
    for case in cases:
        if case.set in SETS:
            groups[(case.set, case.tier)].append(case)
    rows = []
    for (set_name, tier), group in sorted(groups.items(), key=lambda kv: (kv[0][0], tier_key(kv[0][1]))):
        if not networks:
            break
        print(f"  noise level {set_name} / {tier}: {len(group)} cases")
        mosaics = np.stack([c.mosaic for c in group])
        gains = np.stack([c.gains for c in group])
        noise = np.array([c.noise for c in group], np.float32)
        for network in networks:
            for factor in factors:
                outputs = network.run(mosaics, gains, scaled_levels(noise, factor))
                for case, out in zip(group, outputs, strict=True):
                    rows.append({"set": set_name, "tier": tier, "id": case.id, "method": network.name,
                                 "factor": factor, **scores(out, case.target, case.mask, case.binned)})
    return rows


def robustness_markdown(rows: list[dict]) -> str:
    lines = ["# Noise-level robustness", "",
             "PSNR dB linear / display at full strength, with the noise level told to the network "
             "scaled by `factor` (1: the true level).", ""]
    return "\n".join(lines + sweep_markdown(aggregate(rows, "factor"), "factor")) + "\n"
