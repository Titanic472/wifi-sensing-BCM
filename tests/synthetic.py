"""
Syntetyczny generator CSI - przeniesiony do pakietu (wifi_sensing/simulator.py).

Ten plik tylko go reeksportuje, zeby testy i skrypty z fazy 0 dzialaly bez zmian.
"""

from wifi_sensing.simulator import (  # noqa: F401
    EMPTY,
    MOTION,
    STATIC,
    SyntheticCSI,
    SyntheticLineStream,
    format_csi_line,
)
