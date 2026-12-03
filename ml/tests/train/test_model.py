import numpy as np
import pytest

torch = pytest.importorskip("torch")

from rohditor_ml.data.bayer import mosaic_from_rgb, pack  # noqa: E402
from rohditor_ml.train.model import (  # noqa: E402
    LOG_SIGMA_CENTER,
    LOG_SIGMA_SCALE,
    BilinearDemosaic,
    NoiseMap,
    UNet,
    macs_per_megapixel,
    parameter_count,
)


def test_shapes_and_budget():
    model = UNet()
    out = model(torch.zeros(2, 4, 24, 40))
    assert out.shape == (2, 3, 48, 80)
    params, macs = parameter_count(model), macs_per_megapixel(model)
    # Issue #117 budget: at most ~4M parameters and 60 GMAC/MP; the layout estimate is ~2.1M / ~48.
    assert 2.0e6 < params < 2.3e6
    assert 45e9 < macs < 52e9


def test_starts_as_bilinear():
    model = UNet()
    x = torch.rand(1, 4, 16, 16)
    torch.testing.assert_close(model(x), BilinearDemosaic()(x))


def _bilinear(rgb: np.ndarray) -> np.ndarray:
    packed = torch.from_numpy(pack(mosaic_from_rgb(rgb.astype(np.float32))))[None]
    return BilinearDemosaic()(packed)[0].numpy()


def test_bilinear_reproduces_flat_colour_everywhere():
    # Reflect padding keeps the CFA phase, so even the border is exact.
    rgb = np.ones((3, 12, 16)) * np.array([0.7, 0.3, 0.1])[:, None, None]
    np.testing.assert_allclose(_bilinear(rgb), rgb, atol=1e-6)


def test_bilinear_keeps_measured_samples_and_is_exact_on_ramps():
    y, x = np.mgrid[0:12, 0:16].astype(np.float32)
    rgb = np.stack([0.01 * x + 0.02 * y, 0.03 * x, 0.5 - 0.01 * y])
    out = _bilinear(rgb)
    mosaic = mosaic_from_rgb(rgb.astype(np.float32))
    np.testing.assert_allclose(mosaic_from_rgb(out), mosaic, atol=1e-6)
    # A linear ramp is interpolated exactly away from the (mirrored) border.
    np.testing.assert_allclose(out[:, 1:-1, 1:-1], rgb[:, 1:-1, 1:-1], atol=1e-5)


def test_red_and_blue_are_not_swapped():
    rgb = np.zeros((3, 8, 8))
    rgb[0] = 1.0  # pure red scene
    out = _bilinear(rgb)
    assert out[0].min() > 0.99 and out[2].max() < 1e-6


def test_noise_map_matches_the_noise_model():
    # Constant planes: the 3x3 mean is the value itself, so the map is exact.
    values = torch.tensor([0.2, 0.5, 0.5, -0.01])  # R, G1, G2, B (B below black: read noise only)
    packed = values[None, :, None, None].expand(1, 4, 6, 6)
    k, sigma, gains = 2e-3, 1e-3, np.array([2.0, 1.0, 1.5])
    out = NoiseMap()(packed, torch.tensor([[k, sigma]]), torch.from_numpy(gains[None].astype(np.float32)))
    g = gains[[0, 1, 1, 2]]
    expected = np.sqrt(g * k * np.maximum(values.numpy(), 0) + (g * sigma) ** 2)
    np.testing.assert_allclose(out[0, :, 0, 0].numpy(), (np.log(expected) - LOG_SIGMA_CENTER) / LOG_SIGMA_SCALE,
                               rtol=1e-5)
    assert torch.all(out == out[:, :, :1, :1])


def test_noise_map_ignores_most_of_the_noise_itself():
    rng = np.random.default_rng(0)
    flat = np.full((1, 4, 32, 32), 0.3, np.float32)
    noisy = flat + rng.normal(0, 0.02, flat.shape).astype(np.float32)
    level = torch.tensor([[1e-3, 1e-3]]), torch.tensor([[1.0, 1.0, 1.0]])
    clean_map = NoiseMap()(torch.from_numpy(flat), *level)
    noisy_map = NoiseMap()(torch.from_numpy(noisy), *level)
    # The 3x3 mean cuts the noise std by 3; in encoded log-sigma units the map barely moves.
    assert float((noisy_map - clean_map).abs().max()) < 0.03


def test_noise_map_model_takes_the_noise_level():
    model = UNet((8, 16, 32, 64), noise_map=True)
    assert model.encoders[0][0][0].in_channels == 8
    out = model(*model.example_inputs(32, 48))
    assert out.shape == (1, 3, 32, 48)
    # Still starts as bilinear, and the map adds no trained parameters.
    torch.testing.assert_close(out, BilinearDemosaic()(model.example_inputs(32, 48)[0]))
    assert parameter_count(model) - parameter_count(UNet((8, 16, 32, 64))) == 4 * 8 * 9
    # Under 1% more MACs than v1 (issue #253).
    assert macs_per_megapixel(UNet(noise_map=True)) < 1.01 * macs_per_megapixel(UNet())


def test_noise_map_is_fp32_under_autocast():
    rng = np.random.default_rng(1)
    packed = torch.from_numpy(rng.random((1, 4, 16, 16), dtype=np.float32) * 0.05)
    level = torch.tensor([[1e-3, 5e-4]]), torch.tensor([[2.0, 1.0, 1.7]])
    expected = NoiseMap()(packed, *level)
    with torch.autocast("cpu", dtype=torch.bfloat16):
        out = NoiseMap()(packed, *level)
    assert out.dtype == torch.float32
    torch.testing.assert_close(out, expected)
