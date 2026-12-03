"""Aggregating per-case scores into tables, the RCD + noise-reduction baseline and
the go/no-go gate (against that baseline, and against a reference network)."""

from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass

import numpy as np

from .sets import tier_key

METRICS = ("psnr", "ssim", "psnr_display", "ssim_display")
BASELINE = "rcd+nr(best)"


def aggregate(rows: list[dict], sweep: str | None = None) -> dict[tuple, dict]:
    """Mean of every metric per (set, tier, method), plus the case count. With `sweep`,
    that row field (a strength, a noise-level factor) is a fourth key."""
    groups: dict[tuple, list[dict]] = defaultdict(list)
    for row in rows:
        key = (row["set"], row["tier"], row["method"])
        groups[key + (row[sweep],) if sweep else key].append(row)
    return {key: {"n": len(g), **{m: float(np.mean([r[m] for r in g])) for m in METRICS}} for key, g in groups.items()}


def sweep_markdown(table: dict, label: str) -> list[str]:
    """Lines of one table per set from `aggregate(rows, sweep)`: a row per method and
    sweep value (column `label`), a column per tier; PSNR dB linear / display."""
    lines = []
    for set_name in sorted({k[0] for k in table}):
        keys = [k for k in table if k[0] == set_name]
        tiers = sorted({k[1] for k in keys}, key=tier_key)
        lines += [f"## {set_name}", "", f"| method | {label} | " + " | ".join(tiers) + " |",
                  "|---|---|" + "---|" * len(tiers)]
        for method in sorted({k[2] for k in keys}):
            for value in sorted({k[3] for k in keys}):
                cells = []
                for tier in tiers:
                    v = table.get((set_name, tier, method, value))
                    cells.append(f"{v['psnr']:.2f} / {v['psnr_display']:.2f}" if v else "")
                lines.append(f"| {method} | {value:g} | " + " | ".join(cells) + " |")
        lines.append("")
    return lines


def add_best_baseline(table: dict, candidates: list[str], select_by: str = "psnr") -> dict[tuple[str, str], str]:
    """Add `rcd+nr(best)`: per (set, tier), the noise-reduction setting with the best mean
    `select_by` (plain RCD included, so noise reduction can only help). Returns the choice."""
    chosen = {}
    for set_name, tier in {(s, t) for s, t, _ in table}:
        options = [c for c in candidates if (set_name, tier, c) in table]
        if not options:
            continue
        best = max(options, key=lambda c: table[(set_name, tier, c)][select_by])
        table[(set_name, tier, BASELINE)] = table[(set_name, tier, best)]
        chosen[(set_name, tier)] = best
    return chosen


@dataclass(frozen=True)
class GateCheck:
    set: str
    tier: str
    required_db: float  # minimum PSNR gain over `against` (negative: allowed loss)
    gain_db: float
    against: str = BASELINE

    @property
    def passed(self) -> bool:
        return self.gain_db >= self.required_db


def gate(table: dict, model: str) -> list[GateCheck]:
    """The proposed gate (issue #117) on the held-out sets with ground truth:
    >= +1 dB linear PSNR over RCD + NR at the top ISO tier, >= -0.3 dB at base ISO."""
    checks = []
    for set_name in ("pixelshift_sweep", "real_pairs"):
        tiers = sorted({t for s, t, _ in table if s == set_name and t != "clean"}, key=tier_key)
        if not tiers:
            continue
        for tier, required in ((tiers[-1], 1.0), (tiers[0], -0.3)):
            key, ref = (set_name, tier, model), (set_name, tier, BASELINE)
            if key in table and ref in table:
                checks.append(GateCheck(set_name, tier, required, table[key]["psnr"] - table[ref]["psnr"]))
    return checks


def regression(table: dict, model: str, reference: str, tolerance_db: float = 0.1) -> list[GateCheck]:
    """The #253 regression bound: at every tier of the photo sets (not the synthetic charts
    and flat patches), `model` may lose at most `tolerance_db` linear PSNR against the
    `reference` network."""
    checks = []
    for set_name, tier, method in sorted(table, key=lambda k: (k[0], tier_key(k[1]))):
        if method != model or set_name in ("charts", "flat") or (set_name, tier, reference) not in table:
            continue
        gain = table[(set_name, tier, model)]["psnr"] - table[(set_name, tier, reference)]["psnr"]
        checks.append(GateCheck(set_name, tier, -tolerance_db, gain, reference))
    return checks


def markdown(table: dict, chosen: dict, gates: dict[str, list[GateCheck]], methods: list[str]) -> str:
    lines = ["# Neural demosaic evaluation", ""]
    for variant, checks in gates.items():
        verdict = "PASS" if checks and all(c.passed for c in checks) else "FAIL"
        lines += [f"## Gate: `{variant}` {verdict}", "", "| set | tier | against | required dB | gain dB | |",
                  "|---|---|---|---|---|---|"]
        lines += [f"| {c.set} | {c.tier} | {c.against} | {c.required_db:+.1f} | {c.gain_db:+.2f} | "
                  f"{'ok' if c.passed else 'MISS'} |" for c in checks]
        lines.append("")
    lines += ["Charts (zone plate, slanted edge) have no numeric gate: check `crops/charts_*.png` for artifacts.", ""]
    for set_name in sorted({s for s, _, _ in table}):
        tiers = sorted({t for s, t, _ in table if s == set_name}, key=tier_key)
        lines += [f"## {set_name}", "", "PSNR dB linear / display, SSIM display", "",
                  "| method | " + " | ".join(f"{t} (n={table[(set_name, t, methods[0])]['n']})" for t in tiers) + " |",
                  "|---|" + "---|" * len(tiers)]
        for method in [*methods, BASELINE]:
            cells = []
            for t in tiers:
                v = table.get((set_name, t, method))
                cells.append(f"{v['psnr']:.2f} / {v['psnr_display']:.2f} / {v['ssim_display']:.4f}" if v else "")
            lines.append(f"| {method} | " + " | ".join(cells) + " |")
        choice = ", ".join(f"{t}: {chosen[(set_name, t)]}" for t in tiers if (set_name, t) in chosen)
        lines += ["", f"`{BASELINE}` per tier: {choice}", ""]
    return "\n".join(lines) + "\n"
