"""
Nakladka zgodnosci: to samo co `python -m wifi_sensing evaluate`.

Przyjmuje te same opcje co dawniej (--calibration --calib-recording --window
--margin --confirmations --percentile --tolerance --json --plot) oraz nowa
--plot-dir. Cala logika jest w pakiecie wifi_sensing.evaluation.

Przyklady:
    python ocena_nagrania.py nagrania/scenariusz_20261201_120000.tsv
    python ocena_nagrania.py "nagrania/*.tsv" --json wyniki.json --plot
    python ocena_nagrania.py nagranie.tsv --margin 2.0 --window 2
    python ocena_nagrania.py nagranie.tsv --calib-recording nagrania/pusty.tsv
"""

import sys

from wifi_sensing.evaluation.commands import evaluate_main

if __name__ == "__main__":
    sys.exit(evaluate_main(prog="ocena_nagrania.py"))
