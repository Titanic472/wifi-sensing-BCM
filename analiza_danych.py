"""
Nakladka zgodnosci: to samo co `python -m wifi_sensing monitor`.

Przyjmuje te same opcje co dawniej (--port --baudrate --events-dir
--calibration-dir --load-calibration --calib-seconds --calib-delay --window
--margin --confirmations --record --recordings-dir --label --note) oraz nowe
(--config, --no-gui, --duration). Cala logika jest w pakiecie wifi_sensing.

Przyklad:
    python analiza_danych.py --port COM3 --record wejscie_wyjscie --note "2 osoby"
"""

import sys

from wifi_sensing.cli import monitor_main

if __name__ == "__main__":
    sys.exit(monitor_main(prog="analiza_danych.py"))
