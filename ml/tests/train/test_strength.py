import numpy as np
import pytest

torch = pytest.importorskip("torch")

from rohditor_ml.data.bayer import mosaic_from_rgb, pack  # noqa: E402
from rohditor_ml.train.model import BilinearDemosaic  # noqa: E402
from rohditor_ml.train.strength import add_back, pack_rgb, strength_target  # noqa: E402

BILINEAR = BilinearDemosaic()


def _scene(seed: int = 0, h: int = 12, w: int = 16) -> tuple[torch.Tensor, torch.Tensor]:
    """A clean RGB image and the packed residual of some noise on its mosaic."""
    rng = np.random.default_rng(seed)
    rgb = (rng.random((3, h, w)) * 0.5).astype(np.float32)
    noise = rng.normal(0, 0.02, (h, w)).astype(np.float32)
    return torch.from_numpy(rgb)[None], torch.from_numpy(pack(noise))[None]


def test_pack_rgb_matches_the_numpy_mosaic():
    rgb, _ = _scene()
    np.testing.assert_array_equal(pack_rgb(rgb)[0].numpy(), pack(mosaic_from_rgb(rgb[0].numpy())))


def test_strength_target_ends():
    clean, residual = _scene()
    torch.testing.assert_close(strength_target(clean, residual, 1.0, BILINEAR), clean)
    full_grain = strength_target(clean, residual, 0.0, BILINEAR)
    # At a = 0 the photosites carry exactly the noisy values.
    torch.testing.assert_close(pack_rgb(full_grain), pack_rgb(clean) + residual)
    half = strength_target(clean, residual, 0.5, BILINEAR)
    torch.testing.assert_close(half, 0.5 * (clean + full_grain))


def test_per_sample_strengths():
    clean, residual = _scene()
    clean, residual = torch.cat([clean, clean]), torch.cat([residual, residual])
    out = strength_target(clean, residual, torch.tensor([1.0, 0.0]), BILINEAR)
    torch.testing.assert_close(out[0], clean[0])
    torch.testing.assert_close(out[1], strength_target(clean[1:], residual[1:], 0.0, BILINEAR)[0])


def test_add_back_with_a_perfect_network_is_the_target():
    clean, residual = _scene()
    noisy = pack_rgb(clean) + residual
    for a in (0.0, 0.3, 1.0):
        torch.testing.assert_close(add_back(clean, noisy, a, BILINEAR), strength_target(clean, residual, a, BILINEAR))
