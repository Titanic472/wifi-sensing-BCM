"""
Przygotowanie danych testowych z surowych nagran.

Dla kazdego nagrania z pliku opisu (domyslnie configs/dane_testowe.toml):
- wycina poczatek i koniec (wyjscie i powrot operatora),
- usuwa zapis kalibracji z nagrania na zywo (KALIBRACJA_START/KONIEC), bo
  zbierala dane, gdy w pokoju ktos byl,
- wstawia na poczatku znacznik KALIBRACJA_WCZYTANA z kalibracja policzona na
  nagraniu pustego pokoju, wiec `python -m wifi_sensing evaluate` uzywa jej
  bez dodatkowych opcji,
- wpisuje etykiety prawdziwego stanu pokoju z pliku opisu.

Uzycie:
    python przygotuj_dane_testowe.py
    python przygotuj_dane_testowe.py --opis configs/dane_testowe.toml
    python -m wifi_sensing evaluate "nagrania/testowe/*.tsv" --plot
"""

from __future__ import annotations

import argparse
import copy
from datetime import datetime
from pathlib import Path

from wifi_sensing import formats
from wifi_sensing.app import build_pipeline
from wifi_sensing.config import config_from_metadata, read_toml
from wifi_sensing.evaluation.replay import frames_from_entries
from wifi_sensing.model import LABEL, MARK, RAW, State

LABELS = {s.value for s in (State.EMPTY, State.MOTION, State.STATIC)}
# Znaczniki nagrania na zywo, ktore nie pasuja do danych testowych
DROPPED_MARKS = {formats.MARK_CALIBRATION_START, formats.MARK_CALIBRATION_END,
                 formats.MARK_CALIBRATION_ERROR, formats.MARK_CALIBRATION_LOADED,
                 formats.MARK_STATE, formats.MARK_EVENT}


def make_calibration(spec):
    """Kalibracja na przedziale [od_s, do_s] nagrania pustego pokoju."""
    metadata, entries = formats.read_recording(spec["nagranie"])
    t0 = entries[0].time
    a, b = t0 + float(spec["od_s"]), t0 + float(spec["do_s"])
    frames = [f for f in frames_from_entries(entries) if a <= f.time < b]
    pipeline = build_pipeline(config_from_metadata(metadata), follow_calibration_entries=False)
    calibration = pipeline.calibrate_on(frames, a, b)
    calibration["source"] = {"nagranie": Path(spec["nagranie"]).name,
                             "od_s": float(spec["od_s"]), "do_s": float(spec["do_s"])}
    return calibration


def convert(item, calibration, calibration_name, out_dir):
    src = Path(item["plik"])
    metadata, entries = formats.read_recording(src)
    t0 = entries[0].time
    start, end = t0 + float(item["od_s"]), t0 + float(item["do_s"])

    labels = [(t0 + float(t), str(lab)) for t, lab in item["etykiety"]]
    for t, lab in labels:
        if lab not in LABELS:
            raise ValueError(f"{src.name}: nieznana etykieta {lab!r}")
    if labels != sorted(labels) or not labels or labels[0][0] > start:
        raise ValueError(f"{src.name}: etykiety musza byc rosnace i zaczynac sie najpozniej w od_s")
    if labels[-1][0] >= end:
        raise ValueError(f"{src.name}: etykieta po do_s")

    kept = []
    for e in entries:
        if not (start <= e.time < end):
            continue
        if e.kind == LABEL:
            continue  # etykiety bierzemy z opisu
        if e.kind == MARK and formats.split_mark(e.payload)[0] in DROPPED_MARKS:
            continue
        payload = e.payload.replace("\x00", "")
        if e.kind == RAW and not payload.strip():
            continue
        kept.append((e.time, e.kind, payload))

    # Etykieta obowiazujaca w chwili startu idzie na poczatek, reszta w swoim czasie
    first_label = [lab for t, lab in labels if t <= start][-1]
    head = [(start, LABEL, first_label),
            (start, MARK, formats.format_mark(formats.MARK_CALIBRATION_LOADED, {
                "plik": calibration_name, "kalibracja": calibration}))]
    later = [(t, LABEL, lab) for t, lab in labels if t > start]
    body = sorted(kept + later, key=lambda r: r[0])  # sortowanie stabilne

    meta = copy.deepcopy(metadata)
    meta.update({
        "opis": item.get("opis", metadata.get("opis")),
        "dane_testowe": {
            "zrodlo": src.name,
            "od_s": float(item["od_s"]),
            "do_s": float(item["do_s"]),
            "etykiety_s": [[float(t), lab] for t, lab in item["etykiety"]],
            "etykiety_potwierdzone": bool(item.get("potwierdzone", False)),
            "kalibracja": calibration_name,
            "przygotowano": datetime.now().isoformat(timespec="seconds"),
        },
    })

    out = out_dir / f"{item['nazwa']}.tsv"
    writer = formats.RecordingWriter(out, meta)
    try:
        for t, kind, payload in head + body:
            writer._write(t, kind, payload)
    finally:
        writer.close()
    n_csi = sum(1 for _, k, p in kept if k == RAW and p.startswith("CSI,"))
    return out, n_csi, end - start


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[1])
    parser.add_argument("--opis", default="configs/dane_testowe.toml",
                        help="Plik opisu (TOML) z przycieciem i etykietami")
    args = parser.parse_args(argv)

    spec = read_toml(args.opis)
    out_dir = Path(spec.get("wyjscie", "nagrania/testowe"))
    out_dir.mkdir(parents=True, exist_ok=True)

    cal_spec = spec["kalibracja"]
    calibration = make_calibration(cal_spec)
    cal_path = formats.write_calibration(out_dir / cal_spec.get("plik", "kalibracja.json"),
                                         calibration)
    p = calibration["detectors"]["presence"]
    print(f"Kalibracja: {cal_path} ({p['n_frames']} pakietow, "
          f"{p['packets_per_s']:.2f} pakietow/s, progi: ruch {p['motion_threshold']:.4f}, "
          f"odchylenie {p['deviation_threshold']:.3f})")

    for item in spec["nagranie"]:
        out, n_csi, duration = convert(item, calibration, cal_path.name, out_dir)
        note = "" if item.get("potwierdzone") else "  [etykiety do potwierdzenia]"
        print(f"{out}: {duration:.1f} s, {n_csi} pakietow CSI{note}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
