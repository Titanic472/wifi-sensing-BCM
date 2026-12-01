"""Testy cech detektora obecnosci."""

import numpy as np

from wifi_sensing.detectors.presence import compute_features, robust_spread


def test_robust_spread_matches_std_for_gaussian_noise():
    rng = np.random.default_rng(0)
    window = 1.0 + rng.normal(0, 0.05, (4000, 3))
    np.testing.assert_allclose(robust_spread(window), 0.05, rtol=0.05)


def test_single_outlier_packet_does_not_look_like_motion():
    rng = np.random.default_rng(1)
    quiet = 1.0 + rng.normal(0, 0.01, (10, 40))
    glitch = quiet.copy()
    glitch[4] *= 1.6            # jeden znieksztalcony pakiet w oknie
    profile, std = np.ones(40), np.full(40, 0.01)
    m_quiet, _ = compute_features(quiet, profile, std)
    m_glitch, _ = compute_features(glitch, profile, std)
    assert m_glitch < 1.5 * m_quiet
    # odchylenie standardowe ten sam pakiet zamienia w kilkunastokrotnie wiekszy "ruch"
    assert np.std(glitch, axis=0).mean() > 10 * np.std(quiet, axis=0).mean()


def test_sustained_change_is_motion():
    t = np.arange(10) / 10.0
    phase = np.arange(40)
    moving = 1.0 + 0.15 * np.sin(2 * np.pi * 1.3 * t[:, None] + phase[None, :])
    still = np.ones((10, 40))
    profile, std = np.ones(40), np.full(40, 0.01)
    assert compute_features(moving, profile, std)[0] > 0.05
    assert compute_features(still, profile, std)[0] == 0.0
