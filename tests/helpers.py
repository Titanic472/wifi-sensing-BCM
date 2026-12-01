"""Pomocnicze porownania wynikow (rekurencyjne, z tolerancja dla liczb zmiennoprzecinkowych)."""

import pytest


def assert_close(actual, expected, rel=1e-9, path="wynik"):
    """Porownuje zagniezdzone struktury; float z tolerancja, reszta dokladnie."""
    if isinstance(expected, dict):
        assert isinstance(actual, dict), f"{path}: oczekiwano dict"
        assert actual.keys() == expected.keys(), f"{path}: rozne klucze"
        for k in expected:
            assert_close(actual[k], expected[k], rel, f"{path}.{k}")
    elif isinstance(expected, (list, tuple)):
        assert len(actual) == len(expected), f"{path}: rozna dlugosc"
        for i, (a, e) in enumerate(zip(actual, expected)):
            assert_close(a, e, rel, f"{path}[{i}]")
    elif isinstance(expected, float):
        assert actual == pytest.approx(expected, rel=rel, abs=1e-12), path
    else:
        assert actual == expected, path
