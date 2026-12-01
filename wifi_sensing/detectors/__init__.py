"""
Detektory. Import tego pakietu rejestruje wszystkie detektory w DETECTORS.

Nowy detektor: plik w tym katalogu z klasa oznaczona @register_detector,
import ponizej i sekcja w configs/default.toml.
"""

from .base import DETECTORS, Detector, build_detector, register_detector  # noqa: F401
from .presence import PresenceDetector  # noqa: F401
from .fall import FallDetector  # noqa: F401
